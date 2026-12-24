use std::collections::BTreeMap;

use renoa_agent::{ContentBlock, ToolCall, ToolResult};
use renoa_kernel::{
    CancellationInput, CancellationTransition, EffectBatchFacts, EffectFact, EffectOutcome,
    EffectRecovery, LoopDecision, LoopError, LoopInput, SemanticEvent, SettledEffect,
    SettledEffectBatch, UnknownEffectAbandonment, UnknownEffectInput,
};
use serde_json::json;

use super::{
    super::{
        AgentLoop, LoopPhase, checkpoint, decode,
        effect_input::{require_effect_identity, require_effect_request_identity},
        encode,
        interruption::cancelled,
    },
    code_unavailable_events,
};
use crate::{
    code_mode::{
        CodeCallBatch, CodeCallOutcome, CodePluginCall, CodeRun, CodeStep, CodeStepRequest,
        MAX_CODE_WAVE_RESULTS_BYTES, RecordedCallStatus, RecordedCodeCall, failure_model_result,
        failure_text, nested_tool_call, python_result, summarize_tool_result, truncate_summary,
        unknown_call_error, unknown_call_summary,
    },
    pending_tools::PendingToolCalls,
};

enum WaveEffect<'a> {
    Settled(&'a SettledEffect),
    Unknown,
}

enum SettledWaveEntry {
    Outcome(CodeCallOutcome),
    AdapterFailure(String),
}

impl AgentLoop {
    pub(in crate::decision) fn settle_code_calls(
        &self,
        model_turns: u32,
        pending: PendingToolCalls,
        run: CodeRun,
        snapshot: String,
        calls: &CodeCallBatch,
        input: LoopInput,
    ) -> Result<LoopDecision, LoopError> {
        let batch = input
            .effect_batch
            .ok_or_else(|| LoopError::new("Code Mode MCP checkpoint has no settled batch"))?;
        let effects = self.validate_settled_code_batch(&run, calls, &batch)?;
        let mut entries = Vec::with_capacity(calls.len());
        for call in calls.ordered() {
            let identity = run.call_id(call.call_id);
            let effect = *effects
                .get(&identity)
                .ok_or_else(|| LoopError::new("Code Mode MCP result is missing"))?;
            entries.push((call, WaveEffect::Settled(effect)));
        }
        self.settle_wave_entries(model_turns, pending, run, snapshot, &entries, &input.events)
    }

    pub(in crate::decision) fn resolve_unknown_code_calls(
        &self,
        model_turns: u32,
        pending: PendingToolCalls,
        run: CodeRun,
        snapshot: String,
        calls: &CodeCallBatch,
        input: &UnknownEffectInput,
    ) -> Result<LoopDecision, LoopError> {
        let facts = self.validate_code_facts(&run, calls, &input.effect_batch, true)?;
        let mut entries = Vec::with_capacity(calls.len());
        for call in calls.ordered() {
            let identity = run.call_id(call.call_id);
            let fact = *facts
                .get(&identity)
                .ok_or_else(|| LoopError::new("Code Mode MCP effect fact is missing"))?;
            let wave_effect = match fact {
                EffectFact::Settled(effect) => WaveEffect::Settled(effect),
                EffectFact::OutcomeUnknown(_) => WaveEffect::Unknown,
                EffectFact::NotDispatched(_) => {
                    return Err(LoopError::new(
                        "Code Mode unknown wave contains a not-dispatched child",
                    ));
                }
                _ => {
                    return Err(LoopError::new(
                        "Code Mode MCP effect fact version is unsupported",
                    ));
                }
            };
            entries.push((call, wave_effect));
        }
        self.settle_wave_entries(model_turns, pending, run, snapshot, &entries, &input.events)
    }

    fn settle_wave_entries(
        &self,
        model_turns: u32,
        pending: PendingToolCalls,
        mut run: CodeRun,
        snapshot: String,
        entries: &[(&CodePluginCall, WaveEffect<'_>)],
        events: &[SemanticEvent],
    ) -> Result<LoopDecision, LoopError> {
        let code = self.code_executor()?;
        let may_have_changed_state = code.nested_recovery == EffectRecovery::NeverReplay;
        let mut results = BTreeMap::new();
        let mut result_bytes = 0_usize;
        let mut exceeded_wave_bytes = false;
        let mut first_adapter_failure = None;
        let (mut closings, mut seen) = (Vec::new(), BTreeMap::new());
        for &(call, ref wave_effect) in entries {
            let outcome = match settle_one_wave_entry(
                &mut run,
                call,
                wave_effect,
                &code.nested_name,
                may_have_changed_state,
                &mut closings,
                &mut seen,
            )? {
                SettledWaveEntry::Outcome(outcome) => outcome,
                SettledWaveEntry::AdapterFailure(message) => {
                    if first_adapter_failure.is_none() {
                        first_adapter_failure = Some(message);
                    }
                    continue;
                }
            };
            if first_adapter_failure.is_none() && !exceeded_wave_bytes {
                let encoded_bytes = serde_json::to_vec(&outcome)
                    .map_err(|error| {
                        LoopError::new(format!("Code Mode MCP result encoding failed: {error}"))
                    })?
                    .len();
                result_bytes = result_bytes.saturating_add(encoded_bytes);
                if result_bytes > MAX_CODE_WAVE_RESULTS_BYTES {
                    exceeded_wave_bytes = true;
                } else {
                    results.insert(call.call_id.to_string(), outcome);
                }
            }
        }
        if let Some(message) = first_adapter_failure {
            return Self::fail_code_run(&pending, &run, message);
        }
        if exceeded_wave_bytes {
            let error = failure_model_result(
                pending.current(),
                json!("MCP results exceed Code Mode's 2 MiB per-wave limit; request less data."),
                &run,
            )?;
            return Self::append_tool_result(model_turns, pending, error);
        }
        if !closings.is_empty() {
            return super::super::closing::stop_code_run(&pending, &run, &seen, closings, events);
        }
        let request = CodeStepRequest {
            run_id: run.run_id.clone(),
            step: CodeStep::Resume { snapshot, results },
        };
        Self::invoke_code_step(model_turns, pending, run, &request)
    }

    pub(in crate::decision) fn abandon_unknown_code_calls(
        &self,
        pending: &PendingToolCalls,
        run: CodeRun,
        calls: &CodeCallBatch,
        input: &UnknownEffectInput,
    ) -> Result<UnknownEffectAbandonment, LoopError> {
        let facts = self.validate_code_facts(&run, calls, &input.effect_batch, true)?;
        let reported = self.record_fact_wave(run, calls, &facts, false)?;
        let message = failure_text(
            "An MCP call may have finished, but Code Mode could not recover its result.",
            &reported,
        )?;
        Ok(UnknownEffectAbandonment {
            checkpoint: checkpoint(LoopPhase::Terminal)?,
            events: code_unavailable_events(pending, &message)?,
        })
    }

    pub(in crate::decision) fn cancel_code_calls(
        &self,
        pending: &PendingToolCalls,
        run: CodeRun,
        calls: &CodeCallBatch,
        input: &CancellationInput,
    ) -> Result<CancellationTransition, LoopError> {
        let batch = input
            .effect_batch
            .as_ref()
            .ok_or_else(|| LoopError::new("Code Mode MCP cancellation has no effect batch"))?;
        let facts = self.validate_code_facts(&run, calls, batch, false)?;
        let reported = self.record_fact_wave(run, calls, &facts, true)?;
        let message = failure_text(
            "Code Mode was cancelled before its MCP results were resumed in Python.",
            &reported,
        )?;
        cancelled(code_unavailable_events(pending, &message)?)
    }

    fn record_fact_wave(
        &self,
        mut run: CodeRun,
        calls: &CodeCallBatch,
        facts: &BTreeMap<String, &EffectFact>,
        allow_not_dispatched: bool,
    ) -> Result<CodeRun, LoopError> {
        let code = self.code_executor()?;
        let may_have_changed_state = code.nested_recovery == EffectRecovery::NeverReplay;
        for call in calls.ordered() {
            let identity = run.call_id(call.call_id);
            let fact = *facts
                .get(&identity)
                .ok_or_else(|| LoopError::new("Code Mode MCP effect fact is missing"))?;
            match fact {
                EffectFact::NotDispatched(_) if allow_not_dispatched => {}
                EffectFact::NotDispatched(_) => {
                    return Err(LoopError::new(
                        "Code Mode unknown wave contains a not-dispatched child",
                    ));
                }
                EffectFact::Settled(effect) => {
                    let (status, summary) = match &effect.outcome {
                        EffectOutcome::Success(value) => {
                            let result = decode::<ToolResult>("Code Mode MCP tool result", value)?;
                            if result.call_id != identity || result.name != code.nested_name {
                                return Err(LoopError::new(
                                    "Code Mode MCP result identity differs from its request",
                                ));
                            }
                            (
                                if result.is_error {
                                    RecordedCallStatus::Error
                                } else {
                                    RecordedCallStatus::Ok
                                },
                                summarize_tool_result(&result),
                            )
                        }
                        EffectOutcome::Failure { message } => {
                            (RecordedCallStatus::Error, truncate_summary(message))
                        }
                        _ => {
                            return Err(LoopError::new(
                                "Code Mode MCP outcome version is unsupported",
                            ));
                        }
                    };
                    run.calls_log.push(RecordedCodeCall {
                        wave: run.wave,
                        call_id: call.call_id,
                        reference: call.reference.clone(),
                        status,
                        summary,
                        may_have_changed_state,
                    });
                }
                EffectFact::OutcomeUnknown(_) => {
                    run.calls_log.push(RecordedCodeCall {
                        wave: run.wave,
                        call_id: call.call_id,
                        reference: call.reference.clone(),
                        status: RecordedCallStatus::OutcomeUnknown,
                        summary: unknown_call_summary(),
                        may_have_changed_state,
                    });
                }
                _ => {
                    return Err(LoopError::new(
                        "Code Mode MCP effect fact version is unsupported",
                    ));
                }
            }
        }
        Ok(run)
    }

    fn validate_settled_code_batch<'a>(
        &self,
        run: &CodeRun,
        calls: &CodeCallBatch,
        batch: &'a SettledEffectBatch,
    ) -> Result<BTreeMap<String, &'a SettledEffect>, LoopError> {
        let code = self.code_executor()?;
        if batch.effects.len() != calls.len() {
            return Err(LoopError::new(
                "Code Mode MCP result count differs from its call wave",
            ));
        }
        let mut by_id = BTreeMap::new();
        for effect in &batch.effects {
            let request = decode::<ToolCall>("Code Mode MCP request", &effect.request)?;
            if by_id.insert(request.id.clone(), effect).is_some() {
                return Err(LoopError::new(
                    "Code Mode MCP result repeats a call identity",
                ));
            }
        }
        for call in calls.ordered() {
            let expected = nested_tool_call(run, call, &code.nested_name);
            let effect = by_id
                .get(&expected.id)
                .ok_or_else(|| LoopError::new("Code Mode MCP result is missing a call identity"))?;
            require_effect_identity(
                effect,
                &code.nested_binding,
                &encode("Code Mode MCP request", expected)?,
            )?;
        }
        Ok(by_id)
    }

    fn validate_code_facts<'a>(
        &self,
        run: &CodeRun,
        calls: &CodeCallBatch,
        batch: &'a EffectBatchFacts,
        require_unknown: bool,
    ) -> Result<BTreeMap<String, &'a EffectFact>, LoopError> {
        let code = self.code_executor()?;
        if batch.effects.len() != calls.len() {
            return Err(LoopError::new(
                "Code Mode MCP effect facts differ from its call wave",
            ));
        }
        let mut by_id = BTreeMap::new();
        let mut has_unknown = false;
        for fact in &batch.effects {
            let (kind, binding, request) = match fact {
                EffectFact::NotDispatched(effect) => {
                    ("not-dispatched", &effect.binding, &effect.request)
                }
                EffectFact::Settled(effect) => ("settled", &effect.binding, &effect.request),
                EffectFact::OutcomeUnknown(effect) => {
                    has_unknown = true;
                    ("unknown", &effect.binding, &effect.request)
                }
                _ => {
                    return Err(LoopError::new(
                        "Code Mode MCP effect fact version is unsupported",
                    ));
                }
            };
            let call = decode::<ToolCall>("Code Mode MCP fact request", request)?;
            if by_id
                .insert(call.id.clone(), (kind, binding, request, fact))
                .is_some()
            {
                return Err(LoopError::new(
                    "Code Mode MCP effect facts repeat a call identity",
                ));
            }
        }
        let mut validated = BTreeMap::new();
        for call in calls.ordered() {
            let expected = nested_tool_call(run, call, &code.nested_name);
            let (kind, binding, request, fact) = by_id
                .get(&expected.id)
                .ok_or_else(|| LoopError::new("Code Mode MCP effect fact is missing"))?;
            require_effect_request_identity(
                kind,
                binding,
                request,
                &code.nested_binding,
                &encode("Code Mode MCP request", &expected)?,
            )?;
            validated.insert(expected.id, *fact);
        }
        if require_unknown && !has_unknown {
            return Err(LoopError::new(
                "Code Mode unknown-effect batch has no unknown MCP call",
            ));
        }
        Ok(validated)
    }
}

fn settle_one_wave_entry(
    run: &mut CodeRun,
    call: &CodePluginCall,
    wave_effect: &WaveEffect<'_>,
    nested_name: &str,
    may_have_changed_state: bool,
    closings: &mut Vec<renoa_agent::Closing>,
    seen: &mut BTreeMap<String, (Vec<ContentBlock>, bool)>,
) -> Result<SettledWaveEntry, LoopError> {
    match wave_effect {
        WaveEffect::Settled(effect) => {
            let identity = run.call_id(call.call_id);
            let result = match &effect.outcome {
                EffectOutcome::Success(value) => {
                    decode::<ToolResult>("Code Mode MCP tool result", value)?
                }
                EffectOutcome::Failure { message } => {
                    run.calls_log.push(RecordedCodeCall {
                        wave: run.wave,
                        call_id: call.call_id,
                        reference: call.reference.clone(),
                        status: RecordedCallStatus::Error,
                        summary: truncate_summary(message),
                        may_have_changed_state,
                    });
                    return Ok(SettledWaveEntry::AdapterFailure(message.clone()));
                }
                _ => {
                    return Err(LoopError::new(
                        "Code Mode MCP outcome version is unsupported",
                    ));
                }
            };
            if result.call_id != identity || result.name != nested_name {
                return Err(LoopError::new(
                    "Code Mode MCP result identity differs from its request",
                ));
            }
            run.calls_log.push(RecordedCodeCall {
                wave: run.wave,
                call_id: call.call_id,
                reference: call.reference.clone(),
                status: if result.is_error {
                    RecordedCallStatus::Error
                } else {
                    RecordedCallStatus::Ok
                },
                summary: summarize_tool_result(&result),
                may_have_changed_state,
            });
            closings.extend(result.closing.clone());
            seen.insert(
                call.call_id.to_string(),
                (result.content.clone(), result.is_error),
            );
            Ok(SettledWaveEntry::Outcome(CodeCallOutcome::Value {
                value: python_result(&result),
            }))
        }
        WaveEffect::Unknown => {
            let message = unknown_call_error(&call.reference);
            run.calls_log.push(RecordedCodeCall {
                wave: run.wave,
                call_id: call.call_id,
                reference: call.reference.clone(),
                status: RecordedCallStatus::OutcomeUnknown,
                summary: unknown_call_summary(),
                may_have_changed_state,
            });
            seen.insert(
                call.call_id.to_string(),
                (vec![ContentBlock::text(message.clone())], true),
            );
            Ok(SettledWaveEntry::Outcome(CodeCallOutcome::Error {
                message,
            }))
        }
    }
}
