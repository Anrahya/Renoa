use std::collections::BTreeMap;

use renoa_agent::{Message, ToolCall, ToolResult};
use renoa_kernel::{
    CancellationInput, CancellationTransition, EffectBatchFacts, EffectFact, EffectOutcome,
    EffectRequest, LoopDecision, LoopError, LoopInput, SemanticEvent, SettledEffect,
    SettledEffectBatch, UnknownEffectAbandonment, UnknownEffectInput,
};

use super::{
    AgentLoop, LoopPhase, LoopTool, checkpoint, closing, decode,
    effect_input::{require_effect_identity, require_effect_request_identity},
    encode,
    interruption::{cancelled, extract_effect_fact},
    message_event, message_events, unavailable_result,
};
use crate::{
    configuration::ToolConcurrency,
    pending_tools::{ActiveToolBatch, PendingToolCalls},
};

enum DecodedBatch {
    AllOk(Vec<ToolResult>),
    Failed {
        reason: String,
        outcomes: Vec<Option<ToolResult>>,
    },
}

impl AgentLoop {
    pub(super) fn validate_tool_phase(&self, phase: &LoopPhase) -> Result<(), LoopError> {
        let LoopPhase::AwaitingTool { batch, .. } = phase else {
            return Ok(());
        };
        let multi = batch.active().len() > 1;
        for call in batch.active() {
            let tool = self.configured_tool(call)?;
            if multi && tool.concurrency != ToolConcurrency::ParallelSafe {
                return Err(LoopError::new(
                    "parallel tool batch checkpoint contains an exclusive tool",
                ));
            }
        }
        Ok(())
    }

    pub(super) fn request_tool(
        &self,
        model_turns: u32,
        pending: PendingToolCalls,
        input: &LoopInput,
    ) -> Result<LoopDecision, LoopError> {
        if input.effect_batch.is_some() {
            return Err(LoopError::new(
                "a tool-ready checkpoint cannot have a settled effect",
            ));
        }
        let call = pending.current();
        if self.is_code_mode_call(call) {
            return Self::request_code_mode(model_turns, pending, input.operation_id);
        }
        if self.find_tool(&call.name).is_none() {
            let result =
                unavailable_result(call, &format!("Tool `{}` is not available.", call.name));
            return Self::append_tool_result(model_turns, pending, result);
        }
        let batch = pending.take_active_batch(|next| self.is_parallel_safe_tool(next));
        let mut effects = Vec::with_capacity(batch.active().len());
        for active_call in batch.active() {
            let tool = self.configured_tool(active_call)?;
            effects.push(EffectRequest {
                binding: tool.effect_binding.clone(),
                request: encode("tool request", active_call)?,
                recovery: tool.recovery,
            });
        }
        Ok(LoopDecision::InvokeEffects {
            checkpoint: checkpoint(LoopPhase::AwaitingTool { model_turns, batch })?,
            effects,
        })
    }

    pub(super) fn settle_tool_batch(
        &self,
        model_turns: u32,
        batch: ActiveToolBatch,
        events: &[SemanticEvent],
        effect_batch: Option<SettledEffectBatch>,
    ) -> Result<LoopDecision, LoopError> {
        let effect_batch = effect_batch
            .ok_or_else(|| LoopError::new("checkpoint is missing its settled tool result"))?;
        let effects = self.validate_settled_tool_batch(&batch, &effect_batch)?;
        let mut decoded = DecodedBatch::AllOk(Vec::with_capacity(batch.active().len()));
        for (call, effect) in batch.active().iter().zip(effects) {
            match &effect.outcome {
                EffectOutcome::Success(value) => {
                    let result = decode_verified_tool_result(call, value)?;
                    match &mut decoded {
                        DecodedBatch::AllOk(results) => results.push(result),
                        DecodedBatch::Failed { outcomes, .. } => outcomes.push(Some(result)),
                    }
                }
                EffectOutcome::Failure { message } => {
                    decoded = match decoded {
                        DecodedBatch::AllOk(previous) => {
                            let mut outcomes: Vec<Option<ToolResult>> =
                                Vec::with_capacity(batch.active().len());
                            outcomes.extend(previous.into_iter().map(Some));
                            outcomes.push(None);
                            DecodedBatch::Failed {
                                reason: message.clone(),
                                outcomes,
                            }
                        }
                        DecodedBatch::Failed {
                            reason,
                            mut outcomes,
                        } => {
                            outcomes.push(None);
                            DecodedBatch::Failed { reason, outcomes }
                        }
                    };
                }
                _ => {
                    return Err(LoopError::new("tool effect outcome version is unsupported"));
                }
            }
        }
        match decoded {
            DecodedBatch::Failed { reason, outcomes } => {
                Self::fail_tool_batch(&batch, outcomes, reason)
            }
            DecodedBatch::AllOk(mut results) => {
                let mut closings = Vec::new();
                for result in &mut results {
                    if let Some(closing) = result.closing.take() {
                        closings.push((result.name.clone(), closing));
                    }
                }
                if !closings.is_empty() {
                    return closing::close_batch(&batch, results, closings, events);
                }
                Self::append_tool_batch_results(model_turns, batch, results)
            }
        }
    }

    pub(super) fn abandon_unknown_tool_batch(
        &self,
        batch: &ActiveToolBatch,
        input: &UnknownEffectInput,
    ) -> Result<UnknownEffectAbandonment, LoopError> {
        let facts = self.validate_tool_facts(batch, &input.effect_batch, true)?;
        let mut results = Vec::with_capacity(batch.active().len());
        for (call, fact) in batch.active().iter().zip(facts) {
            let result = match fact {
                EffectFact::Settled(settled) => settled_tool_result(
                    call,
                    &settled.outcome,
                    "Tool execution ended without a model-visible result.",
                )?,
                EffectFact::OutcomeUnknown(_) => unavailable_result(
                    call,
                    "This tool may have finished, but Renoa could not recover a definite result.",
                ),
                EffectFact::NotDispatched(_) => unavailable_result(
                    call,
                    "Tool call was not run because an earlier tool outcome is unknown.",
                ),
                _ => {
                    return Err(LoopError::new(
                        "unknown tool effect fact version is unsupported",
                    ));
                }
            };
            results.push(Message::Tool { result });
        }
        results.extend(batch.remaining().map(|call| Message::Tool {
            result: unavailable_result(
                call,
                "Tool call was not run because an earlier tool outcome is unknown.",
            ),
        }));
        Ok(UnknownEffectAbandonment {
            checkpoint: checkpoint(LoopPhase::Terminal)?,
            events: message_events(results)?,
        })
    }

    pub(super) fn cancel_tool_batch(
        &self,
        batch: &ActiveToolBatch,
        input: &CancellationInput,
    ) -> Result<CancellationTransition, LoopError> {
        let effect_batch = input.effect_batch.as_ref().ok_or_else(|| {
            LoopError::new("an awaiting tool checkpoint has no cancellation effect batch")
        })?;
        let facts = self.validate_tool_facts(batch, effect_batch, false)?;
        let mut results = Vec::with_capacity(batch.active().len());
        for (call, fact) in batch.active().iter().zip(facts) {
            let result = match fact {
                EffectFact::NotDispatched(_) => unavailable_result(
                    call,
                    "Tool call was not run because the operation was cancelled.",
                ),
                EffectFact::OutcomeUnknown(_) => unavailable_result(
                    call,
                    "This tool may have finished, but its result is unavailable because the operation was cancelled.",
                ),
                EffectFact::Settled(settled) => settled_tool_result(
                    call,
                    &settled.outcome,
                    "Tool execution ended without a model-visible result before the operation was cancelled.",
                )?,
                _ => {
                    return Err(LoopError::new("effect fact version is unsupported"));
                }
            };
            results.push(Message::Tool { result });
        }
        results.extend(batch.remaining().map(|call| Message::Tool {
            result: unavailable_result(
                call,
                "Tool call was not run because the operation was cancelled.",
            ),
        }));
        cancelled(message_events(results)?)
    }

    pub(super) fn append_tool_result(
        model_turns: u32,
        pending: PendingToolCalls,
        result: ToolResult,
    ) -> Result<LoopDecision, LoopError> {
        let phase = pending
            .advance()
            .map_or(LoopPhase::NeedModel { model_turns }, |pending| {
                LoopPhase::NeedTool {
                    model_turns,
                    pending,
                }
            });
        Ok(LoopDecision::AppendEventsAndContinue {
            checkpoint: checkpoint(phase)?,
            events: vec![message_event(Message::Tool { result })?],
        })
    }

    pub(super) fn fail_tool(
        pending: &PendingToolCalls,
        reason: String,
    ) -> Result<LoopDecision, LoopError> {
        let events = pending
            .iter()
            .enumerate()
            .map(|(position, call)| Message::Tool {
                result: unavailable_result(
                    call,
                    if position == 0 {
                        "Tool execution ended without a model-visible result."
                    } else {
                        "Tool call was not run because an earlier tool failed."
                    },
                ),
            });
        Ok(LoopDecision::Fail {
            checkpoint: checkpoint(LoopPhase::Terminal)?,
            events: message_events(events)?,
            reason,
        })
    }

    fn append_tool_batch_results(
        model_turns: u32,
        batch: ActiveToolBatch,
        results: Vec<ToolResult>,
    ) -> Result<LoopDecision, LoopError> {
        let phase = batch
            .advance()
            .map_or(LoopPhase::NeedModel { model_turns }, |pending| {
                LoopPhase::NeedTool {
                    model_turns,
                    pending,
                }
            });
        Ok(LoopDecision::AppendEventsAndContinue {
            checkpoint: checkpoint(phase)?,
            events: message_events(results.into_iter().map(|result| Message::Tool { result }))?,
        })
    }

    fn fail_tool_batch(
        batch: &ActiveToolBatch,
        outcomes: Vec<Option<ToolResult>>,
        reason: String,
    ) -> Result<LoopDecision, LoopError> {
        let active_messages = batch.active().iter().zip(outcomes).map(|(call, outcome)| {
            let result = match outcome {
                Some(mut result) => {
                    result.closing = None;
                    result
                }
                None => {
                    unavailable_result(call, "Tool execution ended without a model-visible result.")
                }
            };
            Message::Tool { result }
        });
        let remaining_messages = batch.remaining().map(|call| Message::Tool {
            result: unavailable_result(
                call,
                "Tool call was not run because an earlier tool failed.",
            ),
        });
        Ok(LoopDecision::Fail {
            checkpoint: checkpoint(LoopPhase::Terminal)?,
            events: message_events(active_messages.chain(remaining_messages))?,
            reason,
        })
    }

    fn validate_settled_tool_batch<'a>(
        &self,
        batch: &ActiveToolBatch,
        settled: &'a SettledEffectBatch,
    ) -> Result<Vec<&'a SettledEffect>, LoopError> {
        if settled.effects.len() != batch.active().len() {
            return Err(LoopError::new(
                "settled tool batch effect count differs from durable loop state",
            ));
        }
        let mut by_id = BTreeMap::new();
        for effect in &settled.effects {
            let request = decode::<ToolCall>("tool request", &effect.request)?;
            if by_id.insert(request.id, effect).is_some() {
                return Err(LoopError::new("settled tool batch repeats a call identity"));
            }
        }
        let mut ordered = Vec::with_capacity(batch.active().len());
        for call in batch.active() {
            let tool = self.configured_tool(call)?;
            let effect = by_id
                .get(call.id.as_str())
                .copied()
                .ok_or_else(|| LoopError::new("settled tool batch is missing a call identity"))?;
            require_effect_identity(effect, &tool.effect_binding, &encode("tool request", call)?)?;
            ordered.push(effect);
        }
        Ok(ordered)
    }

    fn validate_tool_facts<'a>(
        &self,
        batch: &ActiveToolBatch,
        facts: &'a EffectBatchFacts,
        require_unknown: bool,
    ) -> Result<Vec<&'a EffectFact>, LoopError> {
        if facts.effects.len() != batch.active().len() {
            return Err(LoopError::new(
                "tool effect batch facts differ from durable loop state",
            ));
        }
        let mut by_id = BTreeMap::new();
        let mut has_unknown = false;
        for fact in &facts.effects {
            let (kind, binding, request) = extract_effect_fact(fact)?;
            if matches!(fact, EffectFact::OutcomeUnknown(_)) {
                has_unknown = true;
            }
            let call = decode::<ToolCall>("tool fact request", request)?;
            if by_id
                .insert(call.id, (kind, binding, request, fact))
                .is_some()
            {
                return Err(LoopError::new(
                    "tool effect batch facts repeat a call identity",
                ));
            }
        }
        let mut ordered = Vec::with_capacity(batch.active().len());
        for call in batch.active() {
            let tool = self.configured_tool(call)?;
            let (kind, binding, request, fact) = by_id
                .get(call.id.as_str())
                .ok_or_else(|| LoopError::new("tool effect batch fact is missing"))?;
            require_effect_request_identity(
                kind,
                binding,
                request,
                &tool.effect_binding,
                &encode("tool request", call)?,
            )?;
            ordered.push(*fact);
        }
        if require_unknown && !has_unknown {
            return Err(LoopError::new(
                "unknown effect batch contains no child with an unknown outcome",
            ));
        }
        Ok(ordered)
    }

    fn is_code_mode_call(&self, call: &ToolCall) -> bool {
        self.code_mode
            .as_ref()
            .is_some_and(|code| call.name == code.spec.name)
    }

    fn find_tool(&self, name: &str) -> Option<&LoopTool> {
        self.tools.iter().find(|tool| tool.spec.name == name)
    }

    fn is_parallel_safe_tool(&self, call: &ToolCall) -> bool {
        !self.is_code_mode_call(call)
            && self
                .find_tool(&call.name)
                .is_some_and(|tool| tool.concurrency == ToolConcurrency::ParallelSafe)
    }

    fn configured_tool(&self, call: &ToolCall) -> Result<&LoopTool, LoopError> {
        self.find_tool(&call.name)
            .ok_or_else(|| LoopError::new("awaited tool binding is no longer configured"))
    }
}

fn decode_verified_tool_result(
    call: &ToolCall,
    value: &serde_json::Value,
) -> Result<ToolResult, LoopError> {
    let result = decode::<ToolResult>("tool result", value)?;
    if result.call_id != call.id || result.name != call.name {
        return Err(LoopError::new(
            "tool result identity differs from its persisted request",
        ));
    }
    Ok(result)
}

fn settled_tool_result(
    call: &ToolCall,
    outcome: &EffectOutcome,
    failure_message: &str,
) -> Result<ToolResult, LoopError> {
    match outcome {
        EffectOutcome::Success(value) => {
            let mut result = decode_verified_tool_result(call, value)?;
            // Interrupted operations end without the closing message the tool asked for.
            result.closing = None;
            Ok(result)
        }
        EffectOutcome::Failure { .. } => Ok(unavailable_result(call, failure_message)),
        _ => Err(LoopError::new("tool effect outcome version is unsupported")),
    }
}
