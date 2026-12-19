use std::num::NonZeroU32;

use renoa_agent::ModelRequest;
use renoa_kernel::{EffectOutcome, EffectRequest, LoopDecision, LoopError, LoopInput};

use super::{
    AgentLoop, COMPACTION_EFFECT_BINDING, LoopPhase, checkpoint, decode,
    effect_input::require_effect_digest_identity, encode, require_effect,
};
use crate::{
    CompactionPlan,
    context::{ContextPreparation, ExplicitCompactionPreparation},
    format::{
        CompactionUsage, ModelEffectOutput, compaction_result_event, context_checkpoint_event,
        digest_json_value,
    },
};

#[derive(Clone, Copy)]
enum CompactionContinuation {
    Model { model_turns: u32 },
    Explicit,
}

#[derive(Clone, Copy)]
pub(super) struct CompactionState<'a> {
    pub(super) covered_through_sequence: u64,
    pub(super) request_digest: &'a str,
    pub(super) max_attempts: NonZeroU32,
    pub(super) attempt: NonZeroU32,
    pub(super) prior_usage: CompactionUsage,
}

impl AgentLoop {
    pub(super) fn invoke_compaction(
        &self,
        model_turns: u32,
        plan: &CompactionPlan,
        max_attempts: NonZeroU32,
    ) -> Result<LoopDecision, LoopError> {
        self.invoke_compaction_attempt(
            CompactionContinuation::Model { model_turns },
            plan,
            max_attempts,
            NonZeroU32::MIN,
            CompactionUsage::None,
        )
    }

    fn invoke_compaction_attempt(
        &self,
        continuation: CompactionContinuation,
        plan: &CompactionPlan,
        max_attempts: NonZeroU32,
        attempt: NonZeroU32,
        prior_usage: CompactionUsage,
    ) -> Result<LoopDecision, LoopError> {
        let covered_through_sequence = plan.covered_through_sequence();
        let request = encode("compaction request", plan.summary_request())?;
        let request_digest = digest_json_value(&request);
        let phase = match continuation {
            CompactionContinuation::Model { model_turns } => LoopPhase::AwaitingCompaction {
                model_turns,
                covered_through_sequence,
                request_digest,
                max_attempts,
                attempt,
                prior_usage,
            },
            CompactionContinuation::Explicit => LoopPhase::AwaitingExplicitCompaction {
                covered_through_sequence,
                request_digest,
                max_attempts,
                attempt,
                prior_usage,
            },
        };
        Ok(LoopDecision::InvokeEffects {
            checkpoint: checkpoint(phase)?,
            effects: vec![EffectRequest {
                binding: COMPACTION_EFFECT_BINDING.to_owned(),
                request,
                recovery: self.model_recovery,
            }],
        })
    }

    pub(super) fn request_explicit_compaction(
        &self,
        input: &LoopInput,
    ) -> Result<LoopDecision, LoopError> {
        if input.effect_batch.is_some() {
            return Err(LoopError::new(
                "an explicit-compaction-ready checkpoint cannot have a settled effect",
            ));
        }
        let context = self.build_context_input(input.operation_id, &input.events, false)?;
        let preparation = self
            .context
            .prepare_explicit_compaction(&context)
            .map_err(|error| {
                LoopError::new(format!("explicit context compaction failed: {error}"))
            })?;
        match preparation {
            ExplicitCompactionPreparation::UpToDate {
                estimated_input_tokens,
            } => Ok(LoopDecision::Complete {
                checkpoint: checkpoint(LoopPhase::Terminal)?,
                events: vec![compaction_result_event(estimated_input_tokens)?],
            }),
            ExplicitCompactionPreparation::Compact { plan, max_attempts } => {
                Self::validate_explicit_compaction_plan(&context, &plan)?;
                self.invoke_compaction_attempt(
                    CompactionContinuation::Explicit,
                    &plan,
                    max_attempts,
                    NonZeroU32::MIN,
                    CompactionUsage::None,
                )
            }
            ExplicitCompactionPreparation::CapacityExceeded {
                estimated_input_tokens,
                dispatch_limit_tokens,
            } => {
                Self::context_capacity_failure(estimated_input_tokens, dispatch_limit_tokens, None)
            }
            ExplicitCompactionPreparation::PayloadLimitExceeded {
                estimated_bytes,
                dispatch_limit_bytes,
            } => Self::context_payload_failure(estimated_bytes, dispatch_limit_bytes, None),
        }
    }

    pub(super) fn settle_compaction(
        &self,
        model_turns: u32,
        state: CompactionState<'_>,
        input: LoopInput,
    ) -> Result<LoopDecision, LoopError> {
        self.settle_compaction_for(CompactionContinuation::Model { model_turns }, state, input)
    }

    pub(super) fn settle_explicit_compaction(
        &self,
        state: CompactionState<'_>,
        input: LoopInput,
    ) -> Result<LoopDecision, LoopError> {
        self.settle_compaction_for(CompactionContinuation::Explicit, state, input)
    }

    fn settle_compaction_for(
        &self,
        continuation: CompactionContinuation,
        state: CompactionState<'_>,
        input: LoopInput,
    ) -> Result<LoopDecision, LoopError> {
        let CompactionState {
            covered_through_sequence,
            request_digest,
            max_attempts,
            attempt,
            prior_usage,
        } = state;
        let effect = require_effect(input.effect_batch, "compaction result")?;
        require_effect_digest_identity(&effect, COMPACTION_EFFECT_BINDING, request_digest)?;
        let summary_request: ModelRequest = decode("compaction request", &effect.request)?;
        let plan = CompactionPlan::new(summary_request, covered_through_sequence)
            .map_err(|error| LoopError::new(format!("compaction request is invalid: {error}")))?;
        let explicit_context = match continuation {
            CompactionContinuation::Model { .. } => {
                self.validate_compaction_plan(input.operation_id, &input.events, &plan)?;
                None
            }
            CompactionContinuation::Explicit => {
                let context = self.build_context_input(input.operation_id, &input.events, false)?;
                Self::validate_explicit_compaction_plan(&context, &plan)?;
                Some(context)
            }
        };
        let output = match effect.outcome {
            EffectOutcome::Success(output) => decode("compaction model output", &output)?,
            EffectOutcome::Failure { message } => {
                return Self::compaction_failure(message);
            }
            _ => {
                return Err(LoopError::new(
                    "compaction effect outcome version is unsupported",
                ));
            }
        };
        match output {
            ModelEffectOutput::Completed { response } => {
                let usage = prior_usage.record(response.usage);
                match self.context.validate_compaction(&plan, &response) {
                    Ok(summary) => match continuation {
                        CompactionContinuation::Model { model_turns } => {
                            Ok(LoopDecision::AppendEventsAndContinue {
                                checkpoint: checkpoint(LoopPhase::NeedModel { model_turns })?,
                                events: vec![context_checkpoint_event(
                                    plan.covered_through_sequence(),
                                    summary,
                                    usage.into_option(),
                                )?],
                            })
                        }
                        CompactionContinuation::Explicit => {
                            let context = explicit_context.as_ref().ok_or_else(|| {
                                LoopError::new("explicit compaction context is missing")
                            })?;
                            let estimated_input_tokens = self
                                .context
                                .estimate_after_explicit_compaction(context, &plan, &summary)
                                .map_err(|error| {
                                    LoopError::new(format!(
                                        "explicit context compaction estimate failed: {error}"
                                    ))
                                })?;
                            Ok(LoopDecision::Complete {
                                checkpoint: checkpoint(LoopPhase::Terminal)?,
                                events: vec![
                                    context_checkpoint_event(
                                        plan.covered_through_sequence(),
                                        summary,
                                        usage.into_option(),
                                    )?,
                                    compaction_result_event(estimated_input_tokens)?,
                                ],
                            })
                        }
                    },
                    Err(error) => self.retry_or_fail_compaction(
                        continuation,
                        &plan,
                        max_attempts,
                        attempt,
                        usage,
                        error.to_string(),
                    ),
                }
            }
            ModelEffectOutput::ContextWindowExceeded { message } => Self::compaction_failure(
                format!("compaction request exceeded provider context: {message}"),
            ),
        }
    }

    pub(super) fn compact_after_provider_overflow(
        &self,
        model_turns: u32,
        operation_id: renoa_kernel::OperationId,
        events: &[renoa_kernel::SemanticEvent],
        provider_message: &str,
    ) -> Result<LoopDecision, LoopError> {
        if self
            .config
            .max_model_turns
            .is_some_and(|limit| model_turns >= limit.get())
        {
            return Self::compaction_failure(format!(
                "provider rejected model context after the configured model-turn limit: {provider_message}"
            ));
        }
        match self.prepare_context(operation_id, events, true)? {
            ContextPreparation::Compact { plan, max_attempts } => {
                self.invoke_compaction(model_turns, &plan, max_attempts)
            }
            ContextPreparation::CapacityExceeded {
                estimated_input_tokens,
                dispatch_limit_tokens,
            } => Self::context_capacity_failure(
                estimated_input_tokens,
                dispatch_limit_tokens,
                Some(provider_message),
            ),
            ContextPreparation::PayloadLimitExceeded {
                estimated_bytes,
                dispatch_limit_bytes,
            } => Self::context_payload_failure(
                estimated_bytes,
                dispatch_limit_bytes,
                Some(provider_message),
            ),
            ContextPreparation::Model { .. } => Self::compaction_failure(format!(
                "provider rejected model context, but the configured context strategy produced no compaction plan: {provider_message}"
            )),
        }
    }

    pub(super) fn context_capacity_failure(
        estimated_input_tokens: u64,
        dispatch_limit_tokens: u64,
        provider_message: Option<&str>,
    ) -> Result<LoopDecision, LoopError> {
        let capacity = format!(
            "context cannot be reduced below the provider limit: estimated {estimated_input_tokens} input tokens, dispatch limit {dispatch_limit_tokens}"
        );
        Self::limit_failure(capacity, provider_message)
    }

    pub(super) fn context_payload_failure(
        estimated_bytes: u64,
        dispatch_limit_bytes: u64,
        provider_message: Option<&str>,
    ) -> Result<LoopDecision, LoopError> {
        let capacity = format!(
            "the conversation is too large to send: its messages and images come to \
             {estimated_bytes} bytes against a limit of {dispatch_limit_bytes} bytes, and \
             nothing older can be summarized to make room; start a new conversation, or \
             send fewer or smaller images"
        );
        Self::limit_failure(capacity, provider_message)
    }

    fn limit_failure(
        capacity: String,
        provider_message: Option<&str>,
    ) -> Result<LoopDecision, LoopError> {
        let reason = match provider_message {
            Some(message) => format!("provider rejected model context: {message}; {capacity}"),
            None => capacity,
        };
        Self::compaction_failure(reason)
    }

    fn retry_or_fail_compaction(
        &self,
        continuation: CompactionContinuation,
        plan: &CompactionPlan,
        max_attempts: NonZeroU32,
        attempt: NonZeroU32,
        prior_usage: CompactionUsage,
        reason: String,
    ) -> Result<LoopDecision, LoopError> {
        if attempt >= max_attempts {
            return Self::compaction_failure(reason);
        }
        let next = attempt
            .get()
            .checked_add(1)
            .and_then(NonZeroU32::new)
            .ok_or_else(|| LoopError::new("compaction attempt counter overflowed"))?;
        self.invoke_compaction_attempt(continuation, plan, max_attempts, next, prior_usage)
    }

    fn compaction_failure(reason: String) -> Result<LoopDecision, LoopError> {
        Ok(LoopDecision::Fail {
            checkpoint: checkpoint(LoopPhase::Terminal)?,
            events: Vec::new(),
            reason,
        })
    }
}
