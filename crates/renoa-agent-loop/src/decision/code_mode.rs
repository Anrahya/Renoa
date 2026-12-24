mod wave;

use renoa_agent::Message;
use renoa_kernel::{
    CancellationInput, CancellationTransition, EffectOutcome, EffectRecovery, EffectRequest,
    LoopDecision, LoopError, OperationId, SettledEffectBatch, UnknownEffectAbandonment,
    UnknownEffectInput,
};
use serde_json::json;

use super::{
    AgentLoop, LoopPhase, checkpoint, decode,
    effect_input::{require_effect, require_effect_digest_identity},
    encode,
    interruption::{
        cancelled, require_cancellation_effect_digest_identity,
        require_unknown_effect_digest_identity,
    },
    message_events, unavailable_result,
};
use crate::{
    code_mode::{
        CODE_STEP_EFFECT_BINDING, CodeCallBatch, CodeModeInput, CodeRun, CodeStep, CodeStepOutput,
        CodeStepRequest, MAX_CODE_BYTES, MAX_CODE_RESULT_BYTES, MAX_CODE_SNAPSHOT_BYTES,
        failure_model_result, failure_text, model_result, nested_tool_call,
    },
    format::digest_json_value,
    pending_tools::PendingToolCalls,
};

impl AgentLoop {
    pub(super) fn validate_code_phase(
        &self,
        phase: &LoopPhase,
        operation_id: OperationId,
    ) -> Result<(), LoopError> {
        let (LoopPhase::AwaitingCodeStep {
            model_turns,
            pending,
            run,
            ..
        }
        | LoopPhase::AwaitingCodeCalls {
            model_turns,
            pending,
            run,
            ..
        }) = phase
        else {
            return Ok(());
        };
        let code = self.code_executor()?;
        if pending.current().name != code.spec.name
            || run.run_id != CodeRun::new(operation_id, *model_turns, pending.current()).run_id
        {
            return Err(LoopError::new(
                "Code Mode checkpoint differs from its outer call identity",
            ));
        }
        Ok(())
    }

    pub(super) fn request_code_mode(
        model_turns: u32,
        pending: PendingToolCalls,
        operation_id: OperationId,
    ) -> Result<LoopDecision, LoopError> {
        let call = pending.current();
        let stripped = renoa_agent::strip_activity_field(&call.arguments);
        let input = match serde_json::from_value::<CodeModeInput>(stripped) {
            Ok(input)
                if !input.source.trim().is_empty() && input.source.len() <= MAX_CODE_BYTES =>
            {
                input
            }
            _ => {
                let result = unavailable_result(
                    call,
                    "Code Mode requires nonempty Python source of at most 64 KiB.",
                );
                return Self::append_tool_result(model_turns, pending, result);
            }
        };
        let run = CodeRun::new(operation_id, model_turns, call);
        let request = CodeStepRequest {
            run_id: run.run_id.clone(),
            step: CodeStep::Start {
                source: input.source,
            },
        };
        Self::invoke_code_step(model_turns, pending, run, &request)
    }

    fn invoke_code_step(
        model_turns: u32,
        pending: PendingToolCalls,
        run: CodeRun,
        request: &CodeStepRequest,
    ) -> Result<LoopDecision, LoopError> {
        run.validate_step(request)?;
        let encoded = encode("Code Mode step request", request)?;
        let request_digest = digest_json_value(&encoded);
        Ok(LoopDecision::InvokeEffects {
            checkpoint: checkpoint(LoopPhase::AwaitingCodeStep {
                model_turns,
                pending,
                run,
                request_digest,
            })?,
            effects: vec![EffectRequest {
                binding: CODE_STEP_EFFECT_BINDING.to_owned(),
                request: encoded,
                recovery: EffectRecovery::SafeToReplay,
            }],
        })
    }

    pub(super) fn settle_code_step(
        &self,
        model_turns: u32,
        pending: PendingToolCalls,
        mut run: CodeRun,
        request_digest: &str,
        effect_batch: Option<SettledEffectBatch>,
    ) -> Result<LoopDecision, LoopError> {
        let effect = require_effect(effect_batch, "Code Mode step")?;
        require_effect_digest_identity(&effect, CODE_STEP_EFFECT_BINDING, request_digest)?;
        let request: CodeStepRequest = decode("Code Mode step request", &effect.request)?;
        run.validate_step(&request)?;
        let output = match effect.outcome {
            EffectOutcome::Success(value) => {
                decode::<CodeStepOutput>("Code Mode step output", &value)?
            }
            EffectOutcome::Failure { message } => {
                return Self::fail_code_run(&pending, &run, message);
            }
            _ => {
                return Err(LoopError::new(
                    "Code Mode step outcome version is unsupported",
                ));
            }
        };
        match output {
            CodeStepOutput::Completed { result, is_error } => {
                if is_error {
                    let error = failure_model_result(pending.current(), result, &run)?;
                    return Self::append_tool_result(model_turns, pending, error);
                }
                let encoded_bytes = serde_json::to_vec(&result)
                    .map_err(|error| {
                        LoopError::new(format!("Code Mode final result encoding failed: {error}"))
                    })?
                    .len();
                if encoded_bytes > MAX_CODE_RESULT_BYTES {
                    let error = failure_model_result(
                        pending.current(),
                        json!("Code Mode final result exceeds 1 MiB; return a smaller value."),
                        &run,
                    )?;
                    return Self::append_tool_result(model_turns, pending, error);
                }
                let result = model_result(pending.current(), &result, false)?;
                Self::append_tool_result(model_turns, pending, result)
            }
            CodeStepOutput::Suspended { snapshot, calls } => {
                if snapshot.is_empty() || snapshot.len() > MAX_CODE_SNAPSHOT_BYTES {
                    return Self::fail_code_run(
                        &pending,
                        &run,
                        "Code Mode snapshot is empty or exceeds 2 MiB".to_owned(),
                    );
                }
                let calls = match CodeCallBatch::new(calls) {
                    Ok(calls) => calls,
                    Err(error) => {
                        return Self::fail_code_run(&pending, &run, error.to_string());
                    }
                };
                if let Err(error) = run.add_wave(calls.len()) {
                    return Self::fail_code_run(&pending, &run, error.to_string());
                }
                let code = self
                    .code_mode
                    .as_ref()
                    .ok_or_else(|| LoopError::new("Code Mode binding is no longer configured"))?;
                let effects = calls
                    .ordered()
                    .map(|call| {
                        Ok(EffectRequest {
                            binding: code.nested_binding.clone(),
                            request: encode(
                                "Code Mode MCP request",
                                nested_tool_call(&run, call, &code.nested_name),
                            )?,
                            recovery: code.nested_recovery,
                        })
                    })
                    .collect::<Result<Vec<_>, LoopError>>()?;
                Ok(LoopDecision::InvokeEffects {
                    checkpoint: checkpoint(LoopPhase::AwaitingCodeCalls {
                        model_turns,
                        pending,
                        run,
                        snapshot,
                        calls,
                    })?,
                    effects,
                })
            }
        }
    }

    fn fail_code_run(
        pending: &PendingToolCalls,
        run: &CodeRun,
        reason: String,
    ) -> Result<LoopDecision, LoopError> {
        if run.calls_log.is_empty() {
            return Self::fail_tool(pending, reason);
        }
        let message = failure_text(&reason, run)?;
        Ok(LoopDecision::Fail {
            checkpoint: checkpoint(LoopPhase::Terminal)?,
            events: code_unavailable_events(pending, &message)?,
            reason,
        })
    }

    fn code_executor(&self) -> Result<&super::LoopCodeMode, LoopError> {
        self.code_mode
            .as_ref()
            .ok_or_else(|| LoopError::new("Code Mode binding is no longer configured"))
    }

    pub(super) fn abandon_unknown_code_step(
        &self,
        pending: &PendingToolCalls,
        run: &CodeRun,
        request_digest: &str,
        input: &UnknownEffectInput,
    ) -> Result<UnknownEffectAbandonment, LoopError> {
        self.code_executor()?;
        let actual_request = require_unknown_effect_digest_identity(
            &input.effect_batch,
            CODE_STEP_EFFECT_BINDING,
            request_digest,
        )?;
        let request: CodeStepRequest = decode("Code Mode step request", actual_request)?;
        run.validate_step(&request)?;
        let message = failure_text(
            "Code Mode evaluation ended without a recoverable result.",
            run,
        )?;
        Ok(UnknownEffectAbandonment {
            checkpoint: checkpoint(LoopPhase::Terminal)?,
            events: code_unavailable_events(pending, &message)?,
        })
    }

    pub(super) fn cancel_code_step(
        &self,
        pending: &PendingToolCalls,
        run: &CodeRun,
        request_digest: &str,
        input: &CancellationInput,
    ) -> Result<CancellationTransition, LoopError> {
        self.code_executor()?;
        let batch = input
            .effect_batch
            .as_ref()
            .ok_or_else(|| LoopError::new("Code Mode step cancellation has no effect batch"))?;
        let (_fact, actual_request) = require_cancellation_effect_digest_identity(
            batch,
            CODE_STEP_EFFECT_BINDING,
            request_digest,
        )?;
        let request: CodeStepRequest = decode("Code Mode step request", actual_request)?;
        run.validate_step(&request)?;
        let message = failure_text(
            "Code Mode was cancelled before its result entered conversation history.",
            run,
        )?;
        cancelled(code_unavailable_events(pending, &message)?)
    }
}

fn code_unavailable_events(
    pending: &PendingToolCalls,
    current_message: &str,
) -> Result<Vec<renoa_kernel::NewEvent>, LoopError> {
    let current = Message::Tool {
        result: unavailable_result(pending.current(), current_message),
    };
    let later = pending.remaining().map(|call| Message::Tool {
        result: unavailable_result(
            call,
            "Tool call was not run because Code Mode did not complete.",
        ),
    });
    message_events(std::iter::once(current).chain(later))
}
