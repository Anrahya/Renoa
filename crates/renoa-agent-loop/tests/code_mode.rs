use std::{
    collections::VecDeque,
    num::NonZeroU32,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::{StreamExt as _, stream};
use renoa_agent::{
    AssistantContent, AssistantMetadata, BoxFuture, Closing, ContentBlock, Message, Model,
    ModelError, ModelEvent, ModelEventStream, ModelRequest, ModelResponse, StopReason, Tool,
    ToolCall, ToolError, ToolOutput, ToolSpec, ToolUpdates,
};
use renoa_agent_loop::{
    AgentCommand, AgentLoopBuildError, AgentLoopConfig, AgentToolBinding, CodeCallOutcome,
    CodeModeBinding, CodePluginCall, CodeStep, CodeStepOutput, CodeStepRequest, ContextBinding,
    ModelBinding, build_runtime_with_code_mode,
};
use renoa_kernel::{
    AgentId, CancellationId, Command, CommandId, DriveResult, EffectAdapter, EffectCompletion,
    EffectFuture, EffectInvocation, EffectOutcome, EffectRecovery, EffectStatus, EventCursor,
    Kernel, OperationOutcome, Runtime, SessionId,
};
use serde_json::{Value, json};
use tokio::sync::{Barrier, Notify};
use tokio_util::sync::CancellationToken;

/// Turns a hang into a failure. Each wait here ends in milliseconds when the
/// behavior is right and never when it is wrong, so the bound only has to
/// outlast a loaded CI runner.
const HANG_GUARD: Duration = Duration::from_secs(30);

#[test]
fn code_mode_refuses_a_replayable_mcp_executor() {
    let model = Arc::new(ScriptedModel {
        responses: Mutex::new(VecDeque::new()),
        requests: Arc::new(Mutex::new(Vec::new())),
    });
    let result = build_runtime_with_code_mode(
        AgentLoopConfig::new(
            "Use Code Mode",
            NonZeroU32::new(1).expect("nonzero"),
            NonZeroU32::new(1).expect("nonzero"),
        ),
        ContextBinding::full_history(),
        ModelBinding::new("scripted", model, EffectRecovery::SafeToReplay),
        Vec::new(),
        CodeModeBinding::new(
            "fake-evaluator-v1",
            Arc::new(FakeEvaluator),
            AgentToolBinding::new(
                "mcp-v1",
                Arc::new(UnknownMcpTool),
                EffectRecovery::SafeToReplay,
            ),
        ),
    );
    assert!(matches!(
        result,
        Err(AgentLoopBuildError::ReplayableCodeModeExecutor)
    ));
}

#[tokio::test]
async fn parallel_mcp_calls_are_durable_and_only_one_code_result_enters_model_context() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let agent = AgentId::new();
    let session = SessionId::new();
    kernel.create_agent(agent).expect("create agent");
    kernel
        .create_session(session, agent)
        .expect("create session");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let dispatched = Arc::new(Mutex::new(Vec::new()));
    let runtime = scripted_runtime(&requests, &dispatched);
    let command =
        serde_json::to_value(AgentCommand::text("Do two plugin calls.")).expect("command");
    let admission = kernel
        .submit(session, Command::new(CommandId::new(), command))
        .expect("submit");
    let result = tokio::time::timeout(HANG_GUARD, kernel.drive(session, &runtime))
        .await
        .expect("plugin calls must run concurrently")
        .expect("drive");
    assert_eq!(
        result,
        DriveResult::Finished {
            operation_id: admission.operation_id,
            outcome: OperationOutcome::Completed,
        }
    );

    let calls = dispatched.lock().expect("dispatch lock");
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0].id, calls[1].id);
    assert!(
        calls
            .iter()
            .all(|call| call.name == "tool_execute" && call.id.starts_with("cm-"))
    );
    drop(calls);
    let snapshot = kernel.inspect(session).expect("inspect");
    let batches = &snapshot.operations[0].effect_batches;
    assert_eq!(batches.len(), 5);
    assert_eq!(batches[2].effects.len(), 2);
    assert!(
        batches[2]
            .effects
            .iter()
            .all(|effect| effect.recovery == EffectRecovery::NeverReplay)
    );
    let messages = kernel
        .events_after(session, EventCursor::START)
        .expect("events")
        .events
        .into_iter()
        .map(|event| serde_json::from_value::<Message>(event.payload).expect("message"))
        .collect::<Vec<_>>();
    assert_eq!(
        messages.len(),
        4,
        "nested plugin calls must not enter semantic history"
    );
    assert!(
        matches!(&messages[2], Message::Tool { result } if result.call_id == "outer" && result.name == "code_mode" && !result.is_error)
    );
    let requests = requests.lock().expect("model requests");
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0]
            .tools
            .iter()
            .map(|spec| spec.name.as_str())
            .collect::<Vec<_>>(),
        vec!["code_mode"]
    );
    assert_eq!(requests[1].messages.len(), 3);
    assert!(
        matches!(&requests[1].messages[2], Message::Tool { result } if result.name == "code_mode")
    );
}

struct FailingAfterWaveEvaluator;

impl EffectAdapter for FailingAfterWaveEvaluator {
    fn invoke(&self, invocation: EffectInvocation) -> EffectFuture<'_> {
        Box::pin(async move {
            let request: CodeStepRequest =
                serde_json::from_value(invocation.request).expect("step request");
            let output = match request.step {
                CodeStep::Start { .. } => CodeStepOutput::Suspended {
                    snapshot: "snap-fail".to_owned(),
                    calls: vec![
                        CodePluginCall {
                            call_id: 9,
                            reference: "mcp:create_draft".to_owned(),
                            arguments: json!({"subject": "Hello"}),
                        },
                        CodePluginCall {
                            call_id: 3,
                            reference: "mcp:tag_item".to_owned(),
                            arguments: json!({"tag": "urgent"}),
                        },
                    ],
                },
                CodeStep::Resume { snapshot, results } => {
                    assert_eq!(snapshot, "snap-fail");
                    assert_eq!(results.len(), 2);
                    CodeStepOutput::Completed {
                        result: json!({"error": "KeyError: 'id'"}),
                        is_error: true,
                    }
                }
            };
            EffectOutcome::Success(serde_json::to_value(output).expect("output")).into()
        })
    }
}

struct LongSummaryMcpTool;

impl Tool for LongSummaryMcpTool {
    fn spec(&self) -> &ToolSpec {
        static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
        SPEC.get_or_init(|| ToolSpec {
            name: "tool_execute".to_owned(),
            description: "Long output fixture".to_owned(),
            input_schema: json!({"type": "object"}),
        })
    }

    fn execute(
        &self,
        call: ToolCall,
        _cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let reference = call.arguments["reference"].as_str().expect("reference");
            let text = if reference == "mcp:create_draft" {
                format!("created draft {}", "x".repeat(220))
            } else {
                "tagged urgent".to_owned()
            };
            Ok(ToolOutput {
                content: vec![ContentBlock::text(text)],
                details: None,
                is_error: false,
                closing: None,
            })
        })
    }
}

#[tokio::test]
async fn script_failure_after_two_nested_calls_reports_both_to_the_model() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let agent = AgentId::new();
    let session = SessionId::new();
    kernel.create_agent(agent).expect("create agent");
    kernel
        .create_session(session, agent)
        .expect("create session");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(ScriptedModel {
        responses: Mutex::new(VecDeque::from([
            ModelResponse {
                content: vec![AssistantContent::tool_call(code_call("outer"))],
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
            ModelResponse {
                content: vec![AssistantContent::text("Handled failure")],
                stop_reason: StopReason::Stop,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        ])),
        requests: Arc::clone(&requests),
    });
    let runtime = runtime(
        model,
        Arc::new(LongSummaryMcpTool),
        Arc::new(FailingAfterWaveEvaluator),
    );
    let operation = kernel
        .submit(
            session,
            Command::new(
                CommandId::new(),
                serde_json::to_value(AgentCommand::text("Run failing script.")).expect("command"),
            ),
        )
        .expect("submit")
        .operation_id;
    assert_eq!(
        kernel.drive(session, &runtime).await.expect("drive"),
        DriveResult::Finished {
            operation_id: operation,
            outcome: OperationOutcome::Completed,
        }
    );

    let requests = requests.lock().expect("requests");
    assert_eq!(requests.len(), 2);
    let Message::Tool { result } = &requests[1].messages[2] else {
        panic!("expected outer code_mode tool result");
    };
    assert_eq!(result.call_id, "outer");
    assert!(result.is_error);
    let [ContentBlock::Text { text }] = result.content.as_slice() else {
        panic!("expected single text block: {:?}", result.content);
    };
    let payload: Value = serde_json::from_str(text).expect("structured failure payload");
    assert_eq!(payload["error"], json!("KeyError: 'id'"));
    let completed = payload["completed_calls"]
        .as_array()
        .expect("completed_calls array");
    assert_eq!(completed.len(), 2);
    assert_eq!(completed[0]["wave"], json!(1));
    assert_eq!(completed[0]["call_id"], json!(9));
    assert_eq!(completed[0]["tool"], json!("mcp:create_draft"));
    assert_eq!(completed[0]["status"], json!("ok"));
    assert_eq!(completed[0]["may_have_changed_state"], json!(true));
    let long_summary = completed[0]["summary"].as_str().expect("summary string");
    assert!(
        long_summary.chars().count() <= 160 && long_summary.ends_with('…'),
        "long summary must truncate within 160 chars: {long_summary}"
    );
    assert_eq!(completed[1]["wave"], json!(1));
    assert_eq!(completed[1]["call_id"], json!(3));
    assert_eq!(completed[1]["tool"], json!("mcp:tag_item"));
    assert_eq!(completed[1]["status"], json!("ok"));
    assert_eq!(completed[1]["summary"], json!("tagged urgent"));
    assert_eq!(completed[1]["may_have_changed_state"], json!(true));
}

struct RecoveringEvaluator;

impl EffectAdapter for RecoveringEvaluator {
    fn invoke(&self, invocation: EffectInvocation) -> EffectFuture<'_> {
        Box::pin(async move {
            let request: CodeStepRequest =
                serde_json::from_value(invocation.request).expect("step request");
            let output = match request.step {
                CodeStep::Start { .. } => CodeStepOutput::Suspended {
                    snapshot: "snap-unknown".to_owned(),
                    calls: vec![
                        CodePluginCall {
                            call_id: 9,
                            reference: "mcp:first".to_owned(),
                            arguments: json!({"n": 1}),
                        },
                        CodePluginCall {
                            call_id: 3,
                            reference: "mcp:second".to_owned(),
                            arguments: json!({"n": 2}),
                        },
                    ],
                },
                CodeStep::Resume { snapshot, results } => {
                    assert_eq!(snapshot, "snap-unknown");
                    assert_eq!(results.len(), 2);
                    assert_eq!(
                        result_text(results.get("9").expect("first sibling")),
                        "mcp:first"
                    );
                    let Some(CodeCallOutcome::Error { message }) = results.get("3") else {
                        panic!("expected Error outcome for unknown child");
                    };
                    assert!(
                        message.contains("mcp:second")
                            && message.contains("unknown outcome")
                            && message.contains("Check"),
                        "unexpected unknown error text: {message}"
                    );
                    CodeStepOutput::Completed {
                        result: json!({"first": "mcp:first", "second_error": message}),
                        is_error: false,
                    }
                }
            };
            EffectOutcome::Success(serde_json::to_value(output).expect("output")).into()
        })
    }
}

#[tokio::test]
async fn one_unknown_mcp_child_resumes_python_preserving_sibling_and_never_replaying() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let agent = AgentId::new();
    let session = SessionId::new();
    kernel.create_agent(agent).expect("create agent");
    kernel
        .create_session(session, agent)
        .expect("create session");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(ScriptedModel {
        responses: Mutex::new(VecDeque::from([
            ModelResponse {
                content: vec![AssistantContent::tool_call(code_call("outer"))],
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
            ModelResponse {
                content: vec![AssistantContent::text("Recovered")],
                stop_reason: StopReason::Stop,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        ])),
        requests: Arc::clone(&requests),
    });
    let second_dispatches = Arc::new(AtomicUsize::new(0));
    let runtime = runtime(
        model,
        Arc::new(CountingUnknownMcpTool {
            second_dispatches: Arc::clone(&second_dispatches),
        }),
        Arc::new(RecoveringEvaluator),
    );
    let command = serde_json::to_value(AgentCommand::text("Call both.")).expect("command");
    let operation = kernel
        .submit(session, Command::new(CommandId::new(), command))
        .expect("submit")
        .operation_id;
    assert_eq!(
        kernel.drive(session, &runtime).await.expect("drive"),
        DriveResult::Finished {
            operation_id: operation,
            outcome: OperationOutcome::Completed,
        }
    );
    assert_eq!(second_dispatches.load(Ordering::SeqCst), 1);

    let snapshot = kernel.inspect(session).expect("inspect");
    let children = &snapshot.operations[0].effect_batches[2].effects;
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].status, EffectStatus::Settled);
    assert_eq!(children[0].dispatch_count, 1);
    assert_eq!(children[1].status, EffectStatus::OutcomeUnknown);
    assert_eq!(children[1].dispatch_count, 1);

    let requests = requests.lock().expect("requests");
    assert_eq!(requests.len(), 2);
    let Message::Tool { result } = &requests[1].messages[2] else {
        panic!("expected outer code_mode result");
    };
    assert_eq!(result.call_id, "outer");
    assert!(!result.is_error);
    let [ContentBlock::Text { text }] = result.content.as_slice() else {
        panic!("expected single text block");
    };
    let parsed: Value = serde_json::from_str(text).expect("json result");
    assert_eq!(parsed["first"], json!("mcp:first"));
    assert!(
        parsed["second_error"]
            .as_str()
            .expect("second_error")
            .contains("unknown outcome")
    );
}

struct InterruptedSecondMcpTool {
    dispatches: Arc<AtomicUsize>,
    entered: Arc<Notify>,
    exited: Arc<Notify>,
}

impl Tool for InterruptedSecondMcpTool {
    fn spec(&self) -> &ToolSpec {
        static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
        SPEC.get_or_init(|| ToolSpec {
            name: "tool_execute".to_owned(),
            description: "Counting mock plugin executor".to_owned(),
            input_schema: json!({"type": "object"}),
        })
    }

    fn execute(
        &self,
        call: ToolCall,
        cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        let dispatches = Arc::clone(&self.dispatches);
        let entered = Arc::clone(&self.entered);
        let exited = Arc::clone(&self.exited);
        Box::pin(async move {
            let reference = call.arguments["reference"].as_str().expect("reference");
            if reference == "mcp:second" {
                dispatches.fetch_add(1, Ordering::SeqCst);
                entered.notify_one();
                cancellation.cancelled().await;
                exited.notify_one();
                Err(ToolError::outcome_unknown("interrupted mid-wave"))
            } else {
                Ok(ToolOutput {
                    content: vec![ContentBlock::text(reference)],
                    details: None,
                    is_error: false,
                    closing: None,
                })
            }
        })
    }
}

struct RestartRecoveringEvaluator;

impl EffectAdapter for RestartRecoveringEvaluator {
    fn invoke(&self, invocation: EffectInvocation) -> EffectFuture<'_> {
        Box::pin(async move {
            let request: CodeStepRequest =
                serde_json::from_value(invocation.request).expect("step request");
            let output = match request.step {
                CodeStep::Start { .. } => CodeStepOutput::Suspended {
                    snapshot: "snap-restart".to_owned(),
                    calls: vec![
                        CodePluginCall {
                            call_id: 9,
                            reference: "mcp:first".to_owned(),
                            arguments: json!({"n": 1}),
                        },
                        CodePluginCall {
                            call_id: 3,
                            reference: "mcp:second".to_owned(),
                            arguments: json!({"n": 2}),
                        },
                    ],
                },
                CodeStep::Resume { snapshot, results } => {
                    assert_eq!(snapshot, "snap-restart");
                    assert_eq!(
                        result_text(results.get("9").expect("first settled sibling")),
                        "mcp:first"
                    );
                    assert!(matches!(
                        results.get("3"),
                        Some(CodeCallOutcome::Error { message }) if message.contains("mcp:second")
                    ));
                    CodeStepOutput::Completed {
                        result: json!({"recovered_after_restart": true}),
                        is_error: false,
                    }
                }
            };
            EffectOutcome::Success(serde_json::to_value(output).expect("output")).into()
        })
    }
}

async fn run_interrupted_wave_before_restart(
    database: &std::path::Path,
    session: SessionId,
    second_dispatches: &Arc<AtomicUsize>,
) -> renoa_kernel::OperationId {
    let second_entered = Arc::new(Notify::new());
    let second_exited = Arc::new(Notify::new());
    let kernel = Arc::new(Kernel::open(database).expect("open kernel"));
    let agent = AgentId::new();
    kernel.create_agent(agent).expect("create agent");
    kernel
        .create_session(session, agent)
        .expect("create session");
    let model = Arc::new(ScriptedModel {
        responses: Mutex::new(VecDeque::from([ModelResponse {
            content: vec![AssistantContent::tool_call(code_call("outer"))],
            stop_reason: StopReason::ToolUse,
            usage: None,
            metadata: AssistantMetadata::default(),
        }])),
        requests: Arc::new(Mutex::new(Vec::new())),
    });
    let rt = Arc::new(runtime(
        model,
        Arc::new(InterruptedSecondMcpTool {
            dispatches: Arc::clone(second_dispatches),
            entered: Arc::clone(&second_entered),
            exited: Arc::clone(&second_exited),
        }),
        Arc::new(RestartRecoveringEvaluator),
    ));
    let operation = kernel
        .submit(
            session,
            Command::new(
                CommandId::new(),
                serde_json::to_value(AgentCommand::text("Call both across restart."))
                    .expect("command"),
            ),
        )
        .expect("submit")
        .operation_id;

    let drive_kernel = Arc::clone(&kernel);
    let drive_rt = Arc::clone(&rt);
    let drive_task = tokio::spawn(async move { drive_kernel.drive(session, &drive_rt).await });
    tokio::time::timeout(HANG_GUARD, second_entered.notified())
        .await
        .expect("second child must enter adapter");
    tokio::time::timeout(HANG_GUARD, async {
        loop {
            let snap = kernel.inspect(session).expect("inspect in-flight wave");
            if snap.operations[0]
                .effect_batches
                .get(2)
                .and_then(|batch| batch.effects.first())
                .is_some_and(|effect| effect.status == EffectStatus::Settled)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("first sibling must settle durably before simulated crash");
    drive_task.abort();
    assert!(
        drive_task
            .await
            .expect_err("aborted drive task must report cancellation")
            .is_cancelled()
    );
    tokio::time::timeout(HANG_GUARD, second_exited.notified())
        .await
        .expect("interrupted child must observe cancellation");
    operation
}

#[tokio::test]
async fn unknown_mcp_child_survives_crash_restart_and_resumes_python_without_replaying() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let second_dispatches = Arc::new(AtomicUsize::new(0));
    let session = SessionId::new();
    let operation =
        run_interrupted_wave_before_restart(&database, session, &second_dispatches).await;

    let kernel = tokio::time::timeout(HANG_GUARD, async {
        loop {
            match Kernel::open(&database) {
                Ok(kernel) => break kernel,
                Err(_) => tokio::task::yield_now().await,
            }
        }
    })
    .await
    .expect("reopen kernel after simulated crash");
    let before = kernel.inspect(session).expect("inspect before recovery");
    let wave = &before.operations[0].effect_batches[2].effects;
    assert_eq!(wave[0].status, EffectStatus::Settled);
    assert_eq!(wave[1].status, EffectStatus::DispatchStarted);
    assert_eq!(wave[1].dispatch_count, 1);

    let recovered_model = Arc::new(ScriptedModel {
        responses: Mutex::new(VecDeque::from([ModelResponse {
            content: vec![AssistantContent::text("Recovered after restart")],
            stop_reason: StopReason::Stop,
            usage: None,
            metadata: AssistantMetadata::default(),
        }])),
        requests: Arc::new(Mutex::new(Vec::new())),
    });
    let recovered_rt = runtime(
        recovered_model,
        Arc::new(CountingUnknownMcpTool {
            second_dispatches: Arc::clone(&second_dispatches),
        }),
        Arc::new(RestartRecoveringEvaluator),
    );
    assert_eq!(
        kernel
            .drive(session, &recovered_rt)
            .await
            .expect("recover and complete"),
        DriveResult::Finished {
            operation_id: operation,
            outcome: OperationOutcome::Completed,
        }
    );
    assert_eq!(
        second_dispatches.load(Ordering::SeqCst),
        1,
        "NeverReplay child must never replay after restart"
    );
    let after = kernel.inspect(session).expect("inspect after recovery");
    let wave = &after.operations[0].effect_batches[2].effects;
    assert_eq!(wave[0].status, EffectStatus::Settled);
    assert_eq!(wave[0].dispatch_count, 1);
    assert_eq!(wave[1].status, EffectStatus::OutcomeUnknown);
    assert_eq!(wave[1].dispatch_count, 1);
}

#[tokio::test]
async fn cancellation_during_nested_mcp_calls_balances_outer_calls() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let kernel =
        Arc::new(Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel"));
    let agent = AgentId::new();
    let session = SessionId::new();
    kernel.create_agent(agent).expect("create agent");
    kernel
        .create_session(session, agent)
        .expect("create session");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(ScriptedModel {
        responses: Mutex::new(VecDeque::from([ModelResponse {
            content: vec![
                AssistantContent::tool_call(code_call("outer")),
                AssistantContent::tool_call(code_call("later")),
            ],
            stop_reason: StopReason::ToolUse,
            usage: None,
            metadata: AssistantMetadata::default(),
        }])),
        requests: Arc::clone(&requests),
    });
    let arrival = Arc::new(Barrier::new(3));
    let runtime = Arc::new(runtime(
        model,
        Arc::new(CancelledMcpTool {
            arrival: Arc::clone(&arrival),
        }),
        Arc::new(FakeEvaluator),
    ));
    let operation = kernel
        .submit(
            session,
            Command::new(
                CommandId::new(),
                serde_json::to_value(AgentCommand::text("Run and cancel.")).expect("command"),
            ),
        )
        .expect("submit")
        .operation_id;
    let runner = Arc::clone(&kernel);
    let running_runtime = Arc::clone(&runtime);
    let drive = tokio::spawn(async move { runner.drive(session, running_runtime.as_ref()).await });
    tokio::time::timeout(HANG_GUARD, arrival.wait())
        .await
        .expect("both plugin children must enter the adapter");
    kernel
        .request_cancellation(session, operation, CancellationId::new())
        .expect("request cancellation");
    assert_eq!(
        tokio::time::timeout(HANG_GUARD, drive)
            .await
            .expect("drive must finish")
            .expect("join drive")
            .expect("settle cancellation"),
        DriveResult::Finished {
            operation_id: operation,
            outcome: OperationOutcome::Cancelled,
        }
    );
    let messages = kernel
        .events_after(session, EventCursor::START)
        .expect("events")
        .events
        .into_iter()
        .map(|event| serde_json::from_value::<Message>(event.payload).expect("message"))
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 4);
    assert!(
        matches!(&messages[2], Message::Tool { result } if result.call_id == "outer" && result.is_error)
    );
    assert!(
        matches!(&messages[3], Message::Tool { result } if result.call_id == "later" && result.is_error)
    );
    assert_eq!(requests.lock().expect("requests").len(), 1);
}

#[tokio::test]
async fn cancellation_during_python_evaluation_balances_outer_calls() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let kernel =
        Arc::new(Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel"));
    let agent = AgentId::new();
    let session = SessionId::new();
    kernel.create_agent(agent).expect("create agent");
    kernel
        .create_session(session, agent)
        .expect("create session");
    let model = Arc::new(ScriptedModel {
        responses: Mutex::new(VecDeque::from([ModelResponse {
            content: vec![
                AssistantContent::tool_call(code_call("outer")),
                AssistantContent::tool_call(code_call("later")),
            ],
            stop_reason: StopReason::ToolUse,
            usage: None,
            metadata: AssistantMetadata::default(),
        }])),
        requests: Arc::new(Mutex::new(Vec::new())),
    });
    let invoked = Arc::new(Notify::new());
    let runtime = Arc::new(runtime(
        model,
        Arc::new(UnknownMcpTool),
        Arc::new(CancelledEvaluator {
            invoked: Arc::clone(&invoked),
        }),
    ));
    let operation = kernel
        .submit(
            session,
            Command::new(
                CommandId::new(),
                serde_json::to_value(AgentCommand::text("Cancel Python.")).expect("command"),
            ),
        )
        .expect("submit")
        .operation_id;
    let runner = Arc::clone(&kernel);
    let running_runtime = Arc::clone(&runtime);
    let drive = tokio::spawn(async move { runner.drive(session, running_runtime.as_ref()).await });
    tokio::time::timeout(HANG_GUARD, invoked.notified())
        .await
        .expect("Python evaluator must start");
    kernel
        .request_cancellation(session, operation, CancellationId::new())
        .expect("request cancellation");
    assert_eq!(
        tokio::time::timeout(HANG_GUARD, drive)
            .await
            .expect("drive must finish")
            .expect("join drive")
            .expect("settle cancellation"),
        DriveResult::Finished {
            operation_id: operation,
            outcome: OperationOutcome::Cancelled,
        }
    );
    let messages = kernel
        .events_after(session, EventCursor::START)
        .expect("events")
        .events
        .into_iter()
        .map(|event| serde_json::from_value::<Message>(event.payload).expect("message"))
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 4);
    assert!(
        matches!(&messages[2], Message::Tool { result } if result.call_id == "outer" && result.is_error)
    );
    assert!(
        matches!(&messages[3], Message::Tool { result } if result.call_id == "later" && result.is_error)
    );
    assert_eq!(
        kernel.inspect(session).expect("inspect").operations[0]
            .effect_batches
            .len(),
        2
    );
}

#[tokio::test]
async fn oversized_nested_results_are_not_sent_back_into_python() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let agent = AgentId::new();
    let session = SessionId::new();
    kernel.create_agent(agent).expect("create agent");
    kernel
        .create_session(session, agent)
        .expect("create session");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(ScriptedModel {
        responses: Mutex::new(VecDeque::from([
            ModelResponse {
                content: vec![AssistantContent::tool_call(code_call("outer"))],
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
            ModelResponse {
                content: vec![AssistantContent::text("Done")],
                stop_reason: StopReason::Stop,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        ])),
        requests: Arc::clone(&requests),
    });
    let runtime = runtime(model, Arc::new(OversizedMcpTool), Arc::new(FakeEvaluator));
    let operation = kernel
        .submit(
            session,
            Command::new(
                CommandId::new(),
                serde_json::to_value(AgentCommand::text("Read plugin data.")).expect("command"),
            ),
        )
        .expect("submit")
        .operation_id;
    assert_eq!(
        kernel.drive(session, &runtime).await.expect("drive"),
        DriveResult::Finished {
            operation_id: operation,
            outcome: OperationOutcome::Completed,
        }
    );
    let snapshot = kernel.inspect(session).expect("inspect");
    assert_eq!(snapshot.operations[0].effect_batches.len(), 4);
    let messages = kernel
        .events_after(session, EventCursor::START)
        .expect("events")
        .events
        .into_iter()
        .map(|event| serde_json::from_value::<Message>(event.payload).expect("message"))
        .collect::<Vec<_>>();
    assert!(
        matches!(&messages[2], Message::Tool { result } if result.name == "code_mode" && result.is_error && result.content.iter().any(|block| matches!(block, ContentBlock::Text { text } if text.contains("2 MiB"))))
    );
    assert_eq!(requests.lock().expect("requests").len(), 2);
}

#[tokio::test]
async fn a_nested_call_that_ends_the_turn_stops_python_and_closes_the_turn() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let agent = AgentId::new();
    let session = SessionId::new();
    kernel.create_agent(agent).expect("create agent");
    kernel
        .create_session(session, agent)
        .expect("create session");
    let requests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(ScriptedModel {
        responses: Mutex::new(VecDeque::from([ModelResponse {
            content: vec![AssistantContent::tool_call(code_call("outer"))],
            stop_reason: StopReason::ToolUse,
            usage: None,
            metadata: AssistantMetadata::default(),
        }])),
        requests: Arc::clone(&requests),
    });
    let runtime = runtime(model, Arc::new(ClosingMcpTool), Arc::new(FakeEvaluator));
    let operation = kernel
        .submit(
            session,
            Command::new(
                CommandId::new(),
                serde_json::to_value(AgentCommand::text("Ask before booking.")).expect("command"),
            ),
        )
        .expect("submit")
        .operation_id;
    assert_eq!(
        kernel.drive(session, &runtime).await.expect("drive"),
        DriveResult::Finished {
            operation_id: operation,
            outcome: OperationOutcome::WaitingForInput,
        }
    );
    assert_eq!(
        kernel.inspect(session).expect("inspect").operations[0]
            .effect_batches
            .len(),
        3,
        "model, the first Python step and the call wave; Python never resumes"
    );
    let messages = kernel
        .events_after(session, EventCursor::START)
        .expect("events")
        .events
        .into_iter()
        .map(|event| serde_json::from_value::<Message>(event.payload).expect("message"))
        .collect::<Vec<_>>();
    let [
        _,
        _,
        Message::Tool { result },
        Message::Assistant { content, .. },
    ] = messages.as_slice()
    else {
        panic!("user, call, stopped result, closing: {messages:?}");
    };
    let [ContentBlock::Text { text }] = result.content.as_slice() else {
        panic!("one text block: {result:?}");
    };
    assert!(!result.is_error);
    assert!(
        text.contains("ended the turn")
            && text.contains("mcp:first")
            && text.contains("mcp:second"),
        "the model sees the whole wave: {text}"
    );
    assert_eq!(content, &vec![AssistantContent::text("Book it?")]);
    assert_eq!(requests.lock().expect("requests").len(), 1);
}

#[tokio::test]
async fn code_mode_schema_includes_activity_and_strips_it_before_dispatch() {
    struct NoOpEvaluator;

    impl EffectAdapter for NoOpEvaluator {
        fn invoke(&self, invocation: EffectInvocation) -> EffectFuture<'_> {
            Box::pin(async move {
                let request: CodeStepRequest =
                    serde_json::from_value(invocation.request).expect("step request");
                let CodeStep::Start { source } = request.step else {
                    panic!("expected Start step");
                };
                assert_eq!(source, "return 42");
                let encoded = serde_json::to_value(CodeStepOutput::Completed {
                    result: json!(42),
                    is_error: false,
                })
                .expect("encode");
                EffectOutcome::Success(encoded).into()
            })
        }
    }

    let directory = tempfile::tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let agent = AgentId::new();
    let session = SessionId::new();
    kernel.create_agent(agent).expect("create agent");
    kernel
        .create_session(session, agent)
        .expect("create session");

    let requests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(ScriptedModel {
        responses: Mutex::new(VecDeque::from([
            ModelResponse {
                content: vec![AssistantContent::tool_call(ToolCall {
                    id: "outer-activity".to_owned(),
                    name: "code_mode".to_owned(),
                    arguments: json!({
                        "source": "return 42",
                        "activity": "Running Python snippet"
                    }),
                    thought_signature: None,
                    namespace: None,
                })],
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
            ModelResponse {
                content: vec![AssistantContent::text("Result was 42.")],
                stop_reason: StopReason::Stop,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        ])),
        requests: Arc::clone(&requests),
    });
    let runtime = runtime(model, Arc::new(UnknownMcpTool), Arc::new(NoOpEvaluator));
    let command = serde_json::to_value(AgentCommand::text("Compute 42.")).expect("command");
    let admission = kernel
        .submit(session, Command::new(CommandId::new(), command))
        .expect("submit");
    let result = tokio::time::timeout(HANG_GUARD, kernel.drive(session, &runtime))
        .await
        .expect("code_mode finishes")
        .expect("drive");
    assert_eq!(
        result,
        DriveResult::Finished {
            operation_id: admission.operation_id,
            outcome: OperationOutcome::Completed,
        }
    );

    let requests = requests.lock().expect("model requests");
    let schema = &requests[0].tools[0].input_schema;
    assert_eq!(
        schema["properties"][renoa_agent::ACTIVITY_FIELD]["type"],
        json!("string")
    );
    assert_eq!(schema["required"], json!(["source"]));
    assert!(
        matches!(&requests[1].messages[2], Message::Tool { result } if !result.is_error),
        "code_mode must succeed with activity stripped from deny_unknown_fields CodeModeInput"
    );
}

struct BigSnapshotEvaluator {
    snapshot: String,
    kernel: Arc<Kernel>,
    session: SessionId,
    checkpoint_bytes: Arc<Mutex<Vec<usize>>>,
}

impl EffectAdapter for BigSnapshotEvaluator {
    fn invoke(&self, invocation: EffectInvocation) -> EffectFuture<'_> {
        let snap = self
            .kernel
            .inspect(self.session)
            .expect("inspect in-flight");
        let cp = snap.operations[0]
            .checkpoint
            .as_ref()
            .expect("in-flight AwaitingCodeStep checkpoint");
        let len = serde_json::to_vec(cp.state()).expect("encode cp").len();
        self.checkpoint_bytes.lock().expect("bytes lock").push(len);

        let snapshot = self.snapshot.clone();
        Box::pin(async move {
            let request: CodeStepRequest =
                serde_json::from_value(invocation.request).expect("step request");
            let output = match request.step {
                CodeStep::Start { .. } => CodeStepOutput::Suspended {
                    snapshot,
                    calls: vec![renoa_agent_loop::CodePluginCall {
                        call_id: 1,
                        reference: "demo.echo".to_owned(),
                        arguments: json!({"v": 1}),
                    }],
                },
                CodeStep::Resume { .. } => CodeStepOutput::Completed {
                    result: json!("ok"),
                    is_error: false,
                },
            };
            EffectOutcome::Success(serde_json::to_value(output).expect("encode output")).into()
        })
    }
}

#[tokio::test]
async fn awaiting_code_step_checkpoint_stays_compact_with_large_snapshot() {
    let big_snapshot = "S".repeat(256 * 1024);
    let checkpoint_bytes = Arc::new(Mutex::new(Vec::<usize>::new()));

    let directory = tempfile::tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let kernel = Arc::new(Kernel::open(&database).expect("open kernel"));
    let agent = AgentId::new();
    let session = SessionId::new();
    kernel.create_agent(agent).expect("agent");
    kernel.create_session(session, agent).expect("session");

    let requests = Arc::new(Mutex::new(Vec::new()));
    let dispatched = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(ScriptedModel {
        responses: Mutex::new(VecDeque::from([
            ModelResponse {
                content: vec![AssistantContent::tool_call(code_call("outer-compact"))],
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
            ModelResponse {
                content: vec![AssistantContent::text("Done")],
                stop_reason: StopReason::Stop,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        ])),
        requests,
    });
    let tool = Arc::new(ConcurrentMcpTool {
        spec: ToolSpec {
            name: "tool_execute".to_owned(),
            description: "Hidden plugin executor".to_owned(),
            input_schema: json!({"type": "object"}),
        },
        barrier: Arc::new(Barrier::new(1)),
        dispatched,
    });
    let rt = runtime(
        model,
        tool,
        Arc::new(BigSnapshotEvaluator {
            snapshot: big_snapshot,
            kernel: Arc::clone(&kernel),
            session,
            checkpoint_bytes: Arc::clone(&checkpoint_bytes),
        }),
    );
    let command = serde_json::to_value(AgentCommand::text("Run big snapshot.")).expect("command");
    kernel
        .submit(session, Command::new(CommandId::new(), command))
        .expect("submit");
    assert!(matches!(
        kernel.drive(session, &rt).await.expect("drive"),
        DriveResult::Finished {
            outcome: OperationOutcome::Completed,
            ..
        }
    ));

    let sizes = checkpoint_bytes.lock().expect("bytes lock");
    assert_eq!(sizes.len(), 2, "Start and Resume code steps both ran");
    for (idx, &size) in sizes.iter().enumerate() {
        assert!(
            size < 1024,
            "AwaitingCodeStep checkpoint #{idx} must store a digest, not the 256 KiB snapshot (got {size} B)"
        );
    }
}

fn scripted_runtime(
    requests: &Arc<Mutex<Vec<ModelRequest>>>,
    dispatched: &Arc<Mutex<Vec<ToolCall>>>,
) -> Runtime {
    let model = Arc::new(ScriptedModel {
        responses: Mutex::new(VecDeque::from([
            ModelResponse {
                content: vec![AssistantContent::tool_call(code_call("outer"))],
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
            ModelResponse {
                content: vec![AssistantContent::text("Done")],
                stop_reason: StopReason::Stop,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        ])),
        requests: Arc::clone(requests),
    });
    let tool = Arc::new(ConcurrentMcpTool {
        spec: ToolSpec {
            name: "tool_execute".to_owned(),
            description: "Hidden plugin executor".to_owned(),
            input_schema: json!({"type": "object"}),
        },
        barrier: Arc::new(Barrier::new(2)),
        dispatched: Arc::clone(dispatched),
    });
    runtime(model, tool, Arc::new(FakeEvaluator))
}

fn runtime(
    model: Arc<dyn Model>,
    tool: Arc<dyn Tool>,
    evaluator: Arc<dyn EffectAdapter>,
) -> Runtime {
    build_runtime_with_code_mode(
        AgentLoopConfig::new(
            "Use Code Mode",
            NonZeroU32::new(4).expect("nonzero"),
            NonZeroU32::new(4).expect("nonzero"),
        ),
        ContextBinding::full_history(),
        ModelBinding::new("scripted-model", model, EffectRecovery::SafeToReplay),
        Vec::new(),
        CodeModeBinding::new(
            "fake-evaluator-v1",
            evaluator,
            AgentToolBinding::new("fake-mcp-v1", tool, EffectRecovery::NeverReplay),
        ),
    )
    .expect("runtime")
}

fn code_call(id: &str) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: "code_mode".to_owned(),
        arguments: json!({"source": "await plugin('first', {})"}),
        thought_signature: None,
        namespace: None,
    }
}

struct ScriptedModel {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
}

impl Model for ScriptedModel {
    fn stream(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> ModelEventStream<'_> {
        self.requests.lock().expect("request lock").push(request);
        let response = self
            .responses
            .lock()
            .expect("response lock")
            .pop_front()
            .ok_or_else(|| ModelError::new("scripted model was called too often"));
        stream::once(async move { response.map(|response| ModelEvent::Completed { response }) })
            .boxed()
    }
}

struct FakeEvaluator;

struct CancelledEvaluator {
    invoked: Arc<Notify>,
}

impl EffectAdapter for CancelledEvaluator {
    fn invoke(&self, invocation: EffectInvocation) -> EffectFuture<'_> {
        Box::pin(async move {
            self.invoked.notify_one();
            invocation.cancellation.cancelled().await;
            EffectCompletion::OutcomeUnknown
        })
    }
}

impl EffectAdapter for FakeEvaluator {
    fn invoke(&self, invocation: EffectInvocation) -> EffectFuture<'_> {
        Box::pin(async move {
            let request: CodeStepRequest =
                serde_json::from_value(invocation.request).expect("step request");
            let output = match request.step {
                CodeStep::Start { source } => {
                    assert_eq!(source, "await plugin('first', {})");
                    CodeStepOutput::Suspended {
                        snapshot: "opaque-snapshot".to_owned(),
                        calls: vec![
                            CodePluginCall {
                                call_id: 9,
                                reference: "mcp:first".to_owned(),
                                arguments: json!({"n": 1}),
                            },
                            CodePluginCall {
                                call_id: 3,
                                reference: "mcp:second".to_owned(),
                                arguments: json!({"n": 2}),
                            },
                        ],
                    }
                }
                CodeStep::Resume { snapshot, results } => {
                    assert_eq!(snapshot, "opaque-snapshot");
                    assert_eq!(results.len(), 2);
                    assert!(
                        result_text(results.get("9").expect("first keyed result")) == "mcp:first",
                        "incorrect first keyed result"
                    );
                    assert!(
                        result_text(results.get("3").expect("second keyed result")) == "mcp:second",
                        "incorrect second keyed result"
                    );
                    CodeStepOutput::Completed {
                        result: json!({"done": true}),
                        is_error: false,
                    }
                }
            };
            EffectCompletion::from(EffectOutcome::Success(
                serde_json::to_value(output).expect("output"),
            ))
        })
    }
}

fn result_text(result: &CodeCallOutcome) -> &str {
    let CodeCallOutcome::Value { value } = result else {
        panic!("expected plugin value outcome, got {result:?}")
    };
    value["content"][0]["text"]
        .as_str()
        .expect("plugin result text")
}

struct ConcurrentMcpTool {
    spec: ToolSpec,
    barrier: Arc<Barrier>,
    dispatched: Arc<Mutex<Vec<ToolCall>>>,
}

impl Tool for ConcurrentMcpTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(
        &self,
        call: ToolCall,
        _cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            self.dispatched
                .lock()
                .expect("dispatch lock")
                .push(call.clone());
            self.barrier.wait().await;
            let reference = call.arguments["reference"].as_str().expect("reference");
            Ok(ToolOutput {
                content: vec![ContentBlock::text(reference)],
                details: Some(json!({"reference": reference})),
                is_error: false,
                closing: None,
            })
        })
    }
}

struct CountingUnknownMcpTool {
    second_dispatches: Arc<AtomicUsize>,
}

impl Tool for CountingUnknownMcpTool {
    fn spec(&self) -> &ToolSpec {
        static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
        SPEC.get_or_init(|| ToolSpec {
            name: "tool_execute".to_owned(),
            description: "Counting mock plugin executor".to_owned(),
            input_schema: json!({"type": "object"}),
        })
    }

    fn execute(
        &self,
        call: ToolCall,
        _cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        let second_dispatches = Arc::clone(&self.second_dispatches);
        Box::pin(async move {
            let reference = call.arguments["reference"].as_str().expect("reference");
            if reference == "mcp:second" {
                second_dispatches.fetch_add(1, Ordering::SeqCst);
                Err(ToolError::outcome_unknown("plugin response was lost"))
            } else {
                Ok(ToolOutput {
                    content: vec![ContentBlock::text(reference)],
                    details: None,
                    is_error: false,
                    closing: None,
                })
            }
        })
    }
}

struct UnknownMcpTool;

impl Tool for UnknownMcpTool {
    fn spec(&self) -> &ToolSpec {
        static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
        SPEC.get_or_init(|| ToolSpec {
            name: "tool_execute".to_owned(),
            description: "Mock plugin executor".to_owned(),
            input_schema: json!({"type": "object"}),
        })
    }

    fn execute(
        &self,
        call: ToolCall,
        _cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let reference = call.arguments["reference"].as_str().expect("reference");
            if reference == "mcp:second" {
                Err(ToolError::outcome_unknown("plugin response was lost"))
            } else {
                Ok(ToolOutput {
                    content: vec![ContentBlock::text(reference)],
                    details: None,
                    is_error: false,
                    closing: None,
                })
            }
        })
    }
}

struct CancelledMcpTool {
    arrival: Arc<Barrier>,
}

struct OversizedMcpTool;

impl Tool for OversizedMcpTool {
    fn spec(&self) -> &ToolSpec {
        static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
        SPEC.get_or_init(|| ToolSpec {
            name: "tool_execute".to_owned(),
            description: "Large plugin fixture".to_owned(),
            input_schema: json!({"type": "object"}),
        })
    }

    fn execute(
        &self,
        _call: ToolCall,
        _cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            Ok(ToolOutput {
                content: vec![ContentBlock::text("x".repeat(2 * 1024 * 1024))],
                details: None,
                is_error: false,
                closing: None,
            })
        })
    }
}

impl Tool for CancelledMcpTool {
    fn spec(&self) -> &ToolSpec {
        static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
        SPEC.get_or_init(|| ToolSpec {
            name: "tool_execute".to_owned(),
            description: "Cancellation fixture".to_owned(),
            input_schema: json!({"type": "object"}),
        })
    }

    fn execute(
        &self,
        _call: ToolCall,
        cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            self.arrival.wait().await;
            cancellation.cancelled().await;
            Err(ToolError::outcome_unknown("cancelled after dispatch"))
        })
    }
}

/// Ends the turn when Python calls `mcp:first`, as `ask_owner` does through
/// `tool_execute`; any other reference returns plainly.
struct ClosingMcpTool;

impl Tool for ClosingMcpTool {
    fn spec(&self) -> &ToolSpec {
        static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
        SPEC.get_or_init(|| ToolSpec {
            name: "tool_execute".to_owned(),
            description: "Closing plugin fixture".to_owned(),
            input_schema: json!({"type": "object"}),
        })
    }

    fn execute(
        &self,
        call: ToolCall,
        _cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let reference = call.arguments["reference"]
                .as_str()
                .expect("reference")
                .to_owned();
            let closing = (reference == "mcp:first").then(|| Closing {
                message: "Book it?".to_owned(),
                not_run: "Not run: the turn ended.".to_owned(),
            });
            Ok(ToolOutput {
                content: vec![ContentBlock::text(reference)],
                details: None,
                is_error: false,
                closing,
            })
        })
    }
}
