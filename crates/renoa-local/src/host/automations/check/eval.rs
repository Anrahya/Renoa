//! Host-side bounded Monty execution loop for automation check scripts.

use std::{
    collections::BTreeMap,
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::future::join_all;
use renoa_agent::{ContentBlock, Tool, ToolCall, invoke_tool};
use renoa_agent_loop::{
    CodeCallOutcome, CodePluginCall, CodeStep, CodeStepOutput, CodeStepRequest,
};
use renoa_kernel::{CommandId, SessionId};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[cfg(test)]
pub(crate) use super::outcome::format_untrusted_context;
pub(crate) use super::outcome::parse_result;
use super::{
    CHECK_WALL_DEADLINE, CheckEvaluation, CheckOutcome, DueCheck, MAX_CHECK_CALLS, MAX_CHECK_WAVES,
    outcome::is_fatal_plugin_error,
};
use crate::{LocalHost, code_mode::CodeEvaluationError};

const MAX_WAVE_RESULTS_BYTES: usize = 2 * 1024 * 1024;

/// Evaluates `due` using the Host's pinned [`crate::code_mode::MontyEvaluator`]
/// and read-only Host + MCP tool bindings for `due.agent_id`.
pub(in crate::host::automations) async fn evaluate(
    host: &LocalHost,
    due: DueCheck,
    now_ms: i64,
    cancellation: CancellationToken,
) -> CheckEvaluation {
    let started = Instant::now();
    let Some(evaluator) = host.config.code_mode.as_ref().map(Arc::clone) else {
        return CheckEvaluation {
            due,
            evaluated_at_ms: now_ms,
            outcome: CheckOutcome::Failed {
                error: "Code Mode worker is unavailable on this Host".to_owned(),
            },
            duration_ms: elapsed_ms(started),
            plugin_calls: 0,
        };
    };
    let check_id = crate::stable_id::stable_id(&format!(
        "renoa.automation.check.v1:{}:{}:{}",
        due.automation_id, due.revision, due.due_ms
    ));
    let executor = match crate::plugins::host::executor::read_only_for_check(
        &host.config,
        due.agent_id,
        SessionId::from_uuid(due.automation_id),
        Some(CommandId::from_uuid(check_id)),
    ) {
        Ok(executor) => executor,
        Err(error) => {
            return CheckEvaluation {
                due,
                evaluated_at_ms: now_ms,
                outcome: CheckOutcome::Failed {
                    error: error.to_string(),
                },
                duration_ms: elapsed_ms(started),
                plugin_calls: 0,
            };
        }
    };
    evaluate_with_stepper(
        due,
        now_ms,
        cancellation,
        move |request, globals, cancel| {
            let evaluator = Arc::clone(&evaluator);
            async move {
                evaluator
                    .evaluate_with_globals(request, &globals, &cancel)
                    .await
            }
        },
        executor,
    )
    .await
}

pub(crate) async fn evaluate_with_stepper<F, Fut>(
    due: DueCheck,
    now_ms: i64,
    cancellation: CancellationToken,
    stepper: F,
    executor: Arc<dyn Tool>,
) -> CheckEvaluation
where
    F: FnMut(CodeStepRequest, Vec<(String, Value)>, CancellationToken) -> Fut,
    Fut: Future<Output = Result<CodeStepOutput, CodeEvaluationError>>,
{
    evaluate_with_deadline(
        due,
        now_ms,
        CHECK_WALL_DEADLINE,
        cancellation,
        stepper,
        executor,
    )
    .await
}

pub(crate) async fn evaluate_with_deadline<F, Fut>(
    due: DueCheck,
    now_ms: i64,
    deadline: Duration,
    cancellation: CancellationToken,
    mut stepper: F,
    executor: Arc<dyn Tool>,
) -> CheckEvaluation
where
    F: FnMut(CodeStepRequest, Vec<(String, Value)>, CancellationToken) -> Fut,
    Fut: Future<Output = Result<CodeStepOutput, CodeEvaluationError>>,
{
    let started = Instant::now();
    let mut plugin_calls: u32 = 0;
    let run_id = format!("check-{}-{}", due.automation_id, due.due_ms);
    let globals = vec![
        ("state".to_owned(), due.state.clone()),
        ("now_ms".to_owned(), json!(now_ms)),
        (
            "last_checked_ms".to_owned(),
            due.last_checked_ms.map_or(Value::Null, |v| json!(v)),
        ),
        (
            "last_triggered_ms".to_owned(),
            due.last_triggered_ms.map_or(Value::Null, |v| json!(v)),
        ),
    ];
    // Cancel via child token instead of dropping `drive_waves` so in-flight MCP
    // adapter subprocesses and OAuth refreshes unwind cleanly through their
    // cancellation handlers rather than leaking process groups or locks.
    let wave_cancel = cancellation.child_token();
    let timed_out = Arc::new(AtomicBool::new(false));
    let deadline_cancel = wave_cancel.clone();
    let deadline_flag = Arc::clone(&timed_out);
    let timer = tokio::spawn(async move {
        tokio::select! {
            () = deadline_cancel.cancelled() => {}
            () = tokio::time::sleep(deadline) => {
                deadline_flag.store(true, Ordering::Release);
                deadline_cancel.cancel();
            }
        }
    });
    let mut outcome = drive_waves(
        &run_id,
        &due.script,
        &globals,
        &wave_cancel,
        &mut stepper,
        &executor,
        &mut plugin_calls,
    )
    .await;
    wave_cancel.cancel();
    let _ = timer.await;
    if timed_out.load(Ordering::Acquire) {
        outcome = CheckOutcome::Failed {
            error: format!(
                "automation check exceeded its {}s wall-clock limit",
                deadline.as_secs()
            ),
        };
    }
    CheckEvaluation {
        due,
        evaluated_at_ms: now_ms,
        outcome,
        duration_ms: elapsed_ms(started),
        plugin_calls,
    }
}

async fn drive_waves<F, Fut>(
    run_id: &str,
    script: &str,
    globals: &[(String, Value)],
    cancellation: &CancellationToken,
    stepper: &mut F,
    executor: &Arc<dyn Tool>,
    plugin_calls: &mut u32,
) -> CheckOutcome
where
    F: FnMut(CodeStepRequest, Vec<(String, Value)>, CancellationToken) -> Fut,
    Fut: Future<Output = Result<CodeStepOutput, CodeEvaluationError>>,
{
    let mut wave: u32 = 0;
    let mut step = CodeStep::Start {
        source: script.to_owned(),
    };
    loop {
        if cancellation.is_cancelled() {
            return CheckOutcome::Failed {
                error: "automation check was cancelled".to_owned(),
            };
        }
        let step_globals = if matches!(step, CodeStep::Start { .. }) {
            globals.to_vec()
        } else {
            Vec::new()
        };
        let output = match stepper(
            CodeStepRequest {
                run_id: run_id.to_owned(),
                step,
            },
            step_globals,
            cancellation.clone(),
        )
        .await
        {
            Ok(output) => output,
            Err(
                CodeEvaluationError::User(message) | CodeEvaluationError::Infrastructure(message),
            ) => {
                return CheckOutcome::Failed { error: message };
            }
            Err(CodeEvaluationError::Retryable) => {
                return CheckOutcome::Failed {
                    error: "Code Mode worker timed out or restarted during check".to_owned(),
                };
            }
        };
        match output {
            CodeStepOutput::Completed { result, is_error } => {
                if is_error {
                    let message = result
                        .get("error")
                        .and_then(Value::as_str)
                        .map_or_else(|| result.to_string(), str::to_owned);
                    return CheckOutcome::Failed { error: message };
                }
                return parse_result(result);
            }
            CodeStepOutput::Suspended { snapshot, calls } => {
                wave = wave.saturating_add(1);
                let batch_len = u32::try_from(calls.len()).unwrap_or(u32::MAX);
                *plugin_calls = plugin_calls.saturating_add(batch_len);
                if wave > MAX_CHECK_WAVES || *plugin_calls > MAX_CHECK_CALLS {
                    return CheckOutcome::Failed {
                        error: format!(
                            "automation check exceeded its plugin budget (max {MAX_CHECK_WAVES} waves / {MAX_CHECK_CALLS} calls)"
                        ),
                    };
                }
                let results = match execute_wave(run_id, wave, &calls, executor, cancellation).await
                {
                    Ok(results) => results,
                    Err(error) => return CheckOutcome::Failed { error },
                };
                step = CodeStep::Resume { snapshot, results };
            }
        }
    }
}

async fn execute_wave(
    run_id: &str,
    wave: u32,
    calls: &[CodePluginCall],
    executor: &Arc<dyn Tool>,
    cancellation: &CancellationToken,
) -> Result<BTreeMap<String, CodeCallOutcome>, String> {
    let tool_name = executor.spec().name.clone();
    let futures = calls.iter().map(|call| {
        let executor = Arc::clone(executor);
        let cancel = cancellation.clone();
        let request = ToolCall {
            id: format!("{run_id}:{wave}:{}", call.call_id),
            name: tool_name.clone(),
            arguments: json!({
                "reference": call.reference,
                "arguments": call.arguments,
            }),
            thought_signature: None,
            namespace: None,
        };
        let key = call.call_id.to_string();
        async move {
            let outcome = invoke_tool(Some(executor.as_ref()), request, cancel, None).await;
            (key, outcome)
        }
    });
    let settled = join_all(futures).await;
    let mut results = BTreeMap::new();
    let mut total_bytes: usize = 0;
    for (key, outcome) in settled {
        let value = match outcome {
            Ok(result) => {
                if result.is_error && is_fatal_plugin_error(result.details.as_ref()) {
                    // Fail immediately on read-only policy violations or auth/OAuth
                    // errors so a check script cannot swallow them and sleep forever.
                    let text = result
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            ContentBlock::Text { text } => Some(text.as_str()),
                            ContentBlock::Image { .. } => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    return Err(if text.is_empty() {
                        "plugin call failed with permission or authorization error".to_owned()
                    } else {
                        text
                    });
                }
                json!({
                    "content": result.content,
                    "details": result.details,
                    "is_error": result.is_error,
                })
            }
            Err(unknown) => return Err(unknown.to_string()),
        };
        let bytes = serde_json::to_vec(&value)
            .map_err(|error| format!("plugin result encoding failed: {error}"))?
            .len();
        total_bytes = total_bytes.saturating_add(bytes);
        if total_bytes > MAX_WAVE_RESULTS_BYTES {
            return Err("plugin results exceeded 2 MiB per-wave limit".to_owned());
        }
        results.insert(key, CodeCallOutcome::Value { value });
    }
    Ok(results)
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}
