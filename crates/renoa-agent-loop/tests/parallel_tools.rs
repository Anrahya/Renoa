use std::{
    collections::VecDeque,
    num::NonZeroU32,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use futures_util::{StreamExt, stream};
use renoa_agent::{
    AssistantContent, AssistantMetadata, BoxFuture, ContentBlock, Message, Model, ModelError,
    ModelEvent, ModelEventStream, ModelRequest, ModelResponse, StopReason, Tool, ToolCall,
    ToolError, ToolOutput, ToolSpec, ToolUpdates,
};
use renoa_agent_loop::{
    AgentCommand, AgentLoopConfig, AgentToolBinding, ContextBinding, MESSAGE_EVENT_KIND,
    ModelBinding, ToolConcurrency, build_runtime,
};
use renoa_kernel::{
    AgentId, CancellationId, Command, CommandId, DriveResult, EffectRecovery, EffectStatus,
    EventCursor, Kernel, OperationId, OperationOutcome, SessionId,
};
use serde_json::json;
use tempfile::tempdir;
use tokio::sync::{Barrier, Notify};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn consecutive_parallel_safe_tools_run_in_one_batch_while_exclusive_tools_stay_serialized() {
    let dir = tempdir().expect("dir");
    let (kernel, session_id) = open_session(dir.path().join("kernel.sqlite3"));

    let barrier = Arc::new(Barrier::new(3));
    let active_reads = Arc::new(AtomicUsize::new(0));
    let max_parallel_reads = Arc::new(AtomicUsize::new(0));
    let overlap_during_write = Arc::new(AtomicUsize::new(0));

    let requests = Arc::new(Mutex::new(Vec::new()));
    let model = Arc::new(ScriptedModel::new(
        [
            ModelResponse {
                content: vec![
                    AssistantContent::tool_call(tool_call(
                        "read-1",
                        "read_file",
                        json!({"barrier": true, "delay_ms": 30}),
                    )),
                    AssistantContent::tool_call(tool_call(
                        "read-2",
                        "read_file",
                        json!({"barrier": true, "delay_ms": 15}),
                    )),
                    AssistantContent::tool_call(tool_call(
                        "read-3",
                        "read_file",
                        json!({"barrier": true, "delay_ms": 0}),
                    )),
                    AssistantContent::tool_call(tool_call("write-1", "write_file", json!({}))),
                    AssistantContent::tool_call(tool_call(
                        "read-4",
                        "read_file",
                        json!({"barrier": false, "delay_ms": 0}),
                    )),
                ],
                stop_reason: StopReason::ToolUse,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
            text_response("All done."),
        ],
        Arc::clone(&requests),
    ));

    let runtime = build_runtime(
        AgentLoopConfig::new(
            "system",
            NonZeroU32::new(4).expect("nz"),
            NonZeroU32::new(8).expect("nz"),
        ),
        ContextBinding::full_history(),
        ModelBinding::new("model-v1", model, EffectRecovery::SafeToReplay),
        vec![
            AgentToolBinding::new(
                "read-v1",
                Arc::new(BarrierReadTool {
                    spec: tool_spec("read_file"),
                    barrier,
                    active: Arc::clone(&active_reads),
                    max_active: Arc::clone(&max_parallel_reads),
                }),
                EffectRecovery::SafeToReplay,
            )
            .with_concurrency(ToolConcurrency::ParallelSafe),
            AgentToolBinding::new(
                "write-v1",
                Arc::new(ExclusiveWriteTool {
                    spec: tool_spec("write_file"),
                    active_reads,
                    overlap: Arc::clone(&overlap_during_write),
                }),
                EffectRecovery::NeverReplay,
            ),
        ],
    )
    .expect("build runtime");

    let operation_id = submit(&kernel, session_id, "Read 3, write 1, read 1.");
    assert_eq!(
        kernel.drive(session_id, &runtime).await.expect("drive"),
        DriveResult::Finished {
            operation_id,
            outcome: OperationOutcome::Completed,
        }
    );

    assert_eq!(max_parallel_reads.load(Ordering::SeqCst), 3);
    assert_eq!(overlap_during_write.load(Ordering::SeqCst), 0);

    let inspection = kernel.inspect(session_id).expect("inspect");
    let batch_sizes: Vec<usize> = inspection.operations[0]
        .effect_batches
        .iter()
        .map(|batch| batch.effects.len())
        .collect();
    assert_eq!(batch_sizes, vec![1, 3, 1, 1, 1]);

    let tool_ids = recorded_tool_results(&kernel, session_id)
        .into_iter()
        .map(|result| result.call_id)
        .collect::<Vec<_>>();
    assert_eq!(
        tool_ids,
        vec!["read-1", "read-2", "read-3", "write-1", "read-4"]
    );
}

#[tokio::test]
async fn parallel_tool_batch_recovers_after_crash_without_duplicating_settled_children() {
    let dir = tempdir().expect("dir");
    let db = dir.path().join("kernel.sqlite3");
    let (kernel, session_id) = open_session(&db);
    let kernel = Arc::new(kernel);

    let read_1_calls = Arc::new(AtomicUsize::new(0));
    let read_2_calls = Arc::new(AtomicUsize::new(0));
    let panic_read_2 = Arc::new(AtomicBool::new(true));

    let make_runtime = |model: Arc<dyn Model>, wait_kernel: Arc<Kernel>| {
        build_runtime(
            AgentLoopConfig::new(
                "system",
                NonZeroU32::new(4).expect("nz"),
                NonZeroU32::new(4).expect("nz"),
            ),
            ContextBinding::full_history(),
            ModelBinding::new("model-v1", model, EffectRecovery::SafeToReplay),
            vec![
                AgentToolBinding::new(
                    "read-v1",
                    Arc::new(CrashOnceReadTool {
                        spec: tool_spec("read_file"),
                        kernel: wait_kernel,
                        session_id,
                        read_1_calls: Arc::clone(&read_1_calls),
                        read_2_calls: Arc::clone(&read_2_calls),
                        panic_read_2: Arc::clone(&panic_read_2),
                    }),
                    EffectRecovery::SafeToReplay,
                )
                .with_concurrency(ToolConcurrency::ParallelSafe),
            ],
        )
        .expect("build runtime")
    };

    let first_model = Arc::new(ScriptedModel::new(
        [ModelResponse {
            content: vec![
                AssistantContent::tool_call(tool_call("read-1", "read_file", json!({}))),
                AssistantContent::tool_call(tool_call("read-2", "read_file", json!({}))),
            ],
            stop_reason: StopReason::ToolUse,
            usage: None,
            metadata: AssistantMetadata::default(),
        }],
        Arc::new(Mutex::new(Vec::new())),
    ));
    let rt1 = make_runtime(first_model, Arc::clone(&kernel));
    let operation_id = submit(&kernel, session_id, "Read two files.");
    let driver = Arc::clone(&kernel);
    let crashed = tokio::spawn(async move { driver.drive(session_id, &rt1).await });
    assert!(crashed.await.expect_err("simulated crash").is_panic());
    drop(kernel);

    let reopened = Arc::new(Kernel::open(&db).expect("reopen kernel"));
    let second_model = Arc::new(ScriptedModel::new(
        [text_response("Recovered cleanly.")],
        Arc::new(Mutex::new(Vec::new())),
    ));
    let rt2 = make_runtime(second_model, Arc::clone(&reopened));
    assert_eq!(
        reopened.drive(session_id, &rt2).await.expect("resume"),
        DriveResult::Finished {
            operation_id,
            outcome: OperationOutcome::Completed,
        }
    );

    assert_eq!(
        read_1_calls.load(Ordering::SeqCst),
        1,
        "already-settled child must not replay"
    );
    assert_eq!(
        read_2_calls.load(Ordering::SeqCst),
        2,
        "interrupted SafeToReplay child replays once"
    );
    let results = recorded_tool_results(&reopened, session_id);
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].call_id, "read-1");
    assert_eq!(results[1].call_id, "read-2");
}

#[tokio::test]
async fn parallel_tool_batch_cancellation_preserves_settled_children_and_balances_remaining() {
    let dir = tempdir().expect("dir");
    let (kernel, session_id) = open_session(dir.path().join("kernel.sqlite3"));
    let kernel = Arc::new(kernel);

    let read_1_done = Arc::new(Notify::new());
    let read_2_started = Arc::new(Notify::new());
    let model = Arc::new(ScriptedModel::new(
        [two_reads_and_write_response()],
        Arc::new(Mutex::new(Vec::new())),
    ));
    let runtime = build_runtime(
        AgentLoopConfig::new(
            "system",
            NonZeroU32::new(4).expect("nz"),
            NonZeroU32::new(4).expect("nz"),
        ),
        ContextBinding::full_history(),
        ModelBinding::new("model-v1", model, EffectRecovery::SafeToReplay),
        vec![
            AgentToolBinding::new(
                "read-v1",
                Arc::new(MixedCancelReadTool {
                    spec: tool_spec("read_file"),
                    read_1_done: Arc::clone(&read_1_done),
                    read_2_started: Arc::clone(&read_2_started),
                }),
                EffectRecovery::NeverReplay,
            )
            .with_concurrency(ToolConcurrency::ParallelSafe),
            AgentToolBinding::new(
                "write-v1",
                Arc::new(UnusedTool(tool_spec("write_file"))),
                EffectRecovery::NeverReplay,
            ),
        ],
    )
    .expect("build runtime");

    let operation_id = submit(&kernel, session_id, "Read two then write.");
    let driver = Arc::clone(&kernel);
    let drive_task = tokio::spawn(async move { driver.drive(session_id, &runtime).await });

    tokio::time::timeout(Duration::from_secs(5), read_1_done.notified())
        .await
        .expect("read-1 started");
    tokio::time::timeout(Duration::from_secs(5), read_2_started.notified())
        .await
        .expect("read-2 started");
    wait_for_effect_settled(&kernel, session_id, "read-1").await;

    kernel
        .request_cancellation(session_id, operation_id, CancellationId::new())
        .expect("request cancellation");
    let drive_res = tokio::time::timeout(Duration::from_secs(5), drive_task)
        .await
        .expect("drive settles after cancellation")
        .expect("drive task join")
        .expect("drive result");
    assert_eq!(
        drive_res,
        DriveResult::Finished {
            operation_id,
            outcome: OperationOutcome::Cancelled,
        }
    );

    let results = recorded_tool_results(&kernel, session_id);
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].call_id, "read-1");
    assert!(!results[0].is_error);
    assert_eq!(
        results[0].content,
        vec![ContentBlock::text("settled-read-1")]
    );
    assert_eq!(results[1].call_id, "read-2");
    assert!(results[1].is_error);
    assert_eq!(
        results[1].content,
        vec![ContentBlock::text(
            "This tool may have finished, but its result is unavailable because the operation was cancelled."
        )]
    );
    assert_eq!(results[2].call_id, "write-1");
    assert!(results[2].is_error);
    assert_eq!(
        results[2].content,
        vec![ContentBlock::text(
            "Tool call was not run because the operation was cancelled."
        )]
    );
}

#[tokio::test]
async fn parallel_tool_batch_unknown_abandonment_preserves_settled_sibling_and_balances_remaining()
{
    let dir = tempdir().expect("dir");
    let db = dir.path().join("kernel.sqlite3");
    let (kernel, session_id) = open_session(&db);
    let kernel = Arc::new(kernel);

    let make_runtime = |wait_kernel: Arc<Kernel>| {
        let model = Arc::new(ScriptedModel::new(
            [two_reads_and_write_response()],
            Arc::new(Mutex::new(Vec::new())),
        ));
        build_runtime(
            AgentLoopConfig::new(
                "system",
                NonZeroU32::new(4).expect("nz"),
                NonZeroU32::new(4).expect("nz"),
            ),
            ContextBinding::full_history(),
            ModelBinding::new("model-v1", model, EffectRecovery::SafeToReplay),
            vec![
                AgentToolBinding::new(
                    "read-v1",
                    Arc::new(CrashNeverReplayRead {
                        spec: tool_spec("read_file"),
                        kernel: wait_kernel,
                        session_id,
                    }),
                    EffectRecovery::NeverReplay,
                )
                .with_concurrency(ToolConcurrency::ParallelSafe),
                AgentToolBinding::new(
                    "write-v1",
                    Arc::new(UnusedTool(tool_spec("write_file"))),
                    EffectRecovery::NeverReplay,
                ),
            ],
        )
        .expect("build runtime")
    };

    let operation_id = submit(&kernel, session_id, "Read two then write.");
    let rt1 = make_runtime(Arc::clone(&kernel));
    let driver = Arc::clone(&kernel);
    let crashed = tokio::spawn(async move { driver.drive(session_id, &rt1).await });
    assert!(crashed.await.expect_err("crash").is_panic());
    drop(kernel);

    let reopened = Arc::new(Kernel::open(&db).expect("reopen"));
    let rt2 = make_runtime(Arc::clone(&reopened));
    let drive_res = reopened
        .drive(session_id, &rt2)
        .await
        .expect("drive blocked");
    assert!(matches!(drive_res, DriveResult::Blocked { .. }));

    reopened
        .abandon_unknown_effect(session_id, operation_id, &rt2)
        .expect("abandon unknown parallel batch");

    let results = recorded_tool_results(&reopened, session_id);
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].call_id, "read-1");
    assert!(!results[0].is_error);
    assert_eq!(
        results[0].content,
        vec![ContentBlock::text("settled-sibling")]
    );
    assert_eq!(results[1].call_id, "read-2");
    assert!(results[1].is_error);
    assert_eq!(
        results[1].content,
        vec![ContentBlock::text(
            "This tool may have finished, but Renoa could not recover a definite result."
        )]
    );
    assert_eq!(results[2].call_id, "write-1");
    assert!(results[2].is_error);
    assert_eq!(
        results[2].content,
        vec![ContentBlock::text(
            "Tool call was not run because an earlier tool outcome is unknown."
        )]
    );
}

struct BarrierReadTool {
    spec: ToolSpec,
    barrier: Arc<Barrier>,
    active: Arc<AtomicUsize>,
    max_active: Arc<AtomicUsize>,
}

impl Tool for BarrierReadTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(
        &self,
        call: ToolCall,
        _cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        let barrier = Arc::clone(&self.barrier);
        let active = Arc::clone(&self.active);
        let max_active = Arc::clone(&self.max_active);
        Box::pin(async move {
            let now = active.fetch_add(1, Ordering::SeqCst) + 1;
            max_active.fetch_max(now, Ordering::SeqCst);
            if call.arguments["barrier"].as_bool().unwrap_or(false) {
                tokio::time::timeout(Duration::from_secs(5), barrier.wait())
                    .await
                    .map_err(|_| ToolError::new("parallel barrier timed out"))?;
            }
            let delay_ms = call.arguments["delay_ms"].as_u64().unwrap_or(0);
            if delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            }
            active.fetch_sub(1, Ordering::SeqCst);
            Ok(ToolOutput {
                content: vec![ContentBlock::text(format!("result:{}", call.id))],
                details: None,
                is_error: false,
                closing: None,
            })
        })
    }
}

struct ExclusiveWriteTool {
    spec: ToolSpec,
    active_reads: Arc<AtomicUsize>,
    overlap: Arc<AtomicUsize>,
}

impl Tool for ExclusiveWriteTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(
        &self,
        call: ToolCall,
        _cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        let active_reads = Arc::clone(&self.active_reads);
        let overlap = Arc::clone(&self.overlap);
        Box::pin(async move {
            overlap.fetch_max(active_reads.load(Ordering::SeqCst), Ordering::SeqCst);
            Ok(ToolOutput {
                content: vec![ContentBlock::text(format!("wrote:{}", call.id))],
                details: None,
                is_error: false,
                closing: None,
            })
        })
    }
}

struct CrashOnceReadTool {
    spec: ToolSpec,
    kernel: Arc<Kernel>,
    session_id: SessionId,
    read_1_calls: Arc<AtomicUsize>,
    read_2_calls: Arc<AtomicUsize>,
    panic_read_2: Arc<AtomicBool>,
}

impl Tool for CrashOnceReadTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(
        &self,
        call: ToolCall,
        _cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        let kernel = Arc::clone(&self.kernel);
        let session_id = self.session_id;
        let r1 = Arc::clone(&self.read_1_calls);
        let r2 = Arc::clone(&self.read_2_calls);
        let panic_flag = Arc::clone(&self.panic_read_2);
        Box::pin(async move {
            if call.id == "read-1" {
                r1.fetch_add(1, Ordering::SeqCst);
            } else {
                r2.fetch_add(1, Ordering::SeqCst);
                if panic_flag.swap(false, Ordering::SeqCst) {
                    wait_for_effect_settled(&kernel, session_id, "read-1").await;
                    panic!("simulated crash during parallel read-2");
                }
            }
            Ok(ToolOutput {
                content: vec![ContentBlock::text(format!("ok:{}", call.id))],
                details: None,
                is_error: false,
                closing: None,
            })
        })
    }
}

struct MixedCancelReadTool {
    spec: ToolSpec,
    read_1_done: Arc<Notify>,
    read_2_started: Arc<Notify>,
}

impl Tool for MixedCancelReadTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(
        &self,
        call: ToolCall,
        cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        let done = Arc::clone(&self.read_1_done);
        let started = Arc::clone(&self.read_2_started);
        Box::pin(async move {
            if call.id == "read-1" {
                done.notify_one();
                return Ok(ToolOutput {
                    content: vec![ContentBlock::text("settled-read-1")],
                    details: None,
                    is_error: false,
                    closing: None,
                });
            }
            started.notify_one();
            cancellation.cancelled().await;
            Err(ToolError::outcome_unknown("cancelled mid-flight"))
        })
    }
}

struct CrashNeverReplayRead {
    spec: ToolSpec,
    kernel: Arc<Kernel>,
    session_id: SessionId,
}

impl Tool for CrashNeverReplayRead {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(
        &self,
        call: ToolCall,
        _cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        let kernel = Arc::clone(&self.kernel);
        let session_id = self.session_id;
        Box::pin(async move {
            if call.id == "read-1" {
                return Ok(ToolOutput {
                    content: vec![ContentBlock::text("settled-sibling")],
                    details: None,
                    is_error: false,
                    closing: None,
                });
            }
            wait_for_effect_settled(&kernel, session_id, "read-1").await;
            panic!("crash while NeverReplay sibling is in flight");
        })
    }
}

async fn wait_for_effect_settled(kernel: &Kernel, session_id: SessionId, call_id: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let inspection = kernel.inspect(session_id).expect("inspect session");
        let settled = inspection.operations.iter().any(|op| {
            op.effect_batches.iter().any(|batch| {
                batch.effects.iter().any(|effect| {
                    effect.status == EffectStatus::Settled
                        && effect
                            .request
                            .as_ref()
                            .and_then(|req| req.get("id"))
                            .and_then(serde_json::Value::as_str)
                            == Some(call_id)
                })
            })
        });
        if settled {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for `{call_id}` to settle durably"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

struct UnusedTool(ToolSpec);

impl Tool for UnusedTool {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }

    fn execute(
        &self,
        _call: ToolCall,
        _cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async { panic!("remaining exclusive tool must never run") })
    }
}

fn open_session(path: impl AsRef<std::path::Path>) -> (Kernel, SessionId) {
    let kernel = Kernel::open(path).expect("open kernel");
    let (agent_id, session_id) = (AgentId::new(), SessionId::new());
    kernel.create_agent(agent_id).expect("create agent");
    kernel
        .create_session(session_id, agent_id)
        .expect("create session");
    (kernel, session_id)
}

fn two_reads_and_write_response() -> ModelResponse {
    ModelResponse {
        content: vec![
            AssistantContent::tool_call(tool_call("read-1", "read_file", json!({}))),
            AssistantContent::tool_call(tool_call("read-2", "read_file", json!({}))),
            AssistantContent::tool_call(tool_call("write-1", "write_file", json!({}))),
        ],
        stop_reason: StopReason::ToolUse,
        usage: None,
        metadata: AssistantMetadata::default(),
    }
}

fn tool_spec(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.to_owned(),
        description: format!("test {name}"),
        input_schema: json!({"type": "object"}),
    }
}

fn tool_call(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments,
        thought_signature: None,
        namespace: None,
    }
}

fn text_response(text: &str) -> ModelResponse {
    ModelResponse {
        content: vec![AssistantContent::text(text)],
        stop_reason: StopReason::Stop,
        usage: None,
        metadata: AssistantMetadata::default(),
    }
}

fn submit(kernel: &Kernel, session_id: SessionId, text: &str) -> OperationId {
    let content = serde_json::to_value(AgentCommand::text(text)).expect("encode command");
    kernel
        .submit(session_id, Command::new(CommandId::new(), content))
        .expect("submit")
        .operation_id
}

fn recorded_tool_results(kernel: &Kernel, session_id: SessionId) -> Vec<renoa_agent::ToolResult> {
    kernel
        .events_after(session_id, EventCursor::START)
        .expect("events")
        .events
        .into_iter()
        .filter(|event| event.kind == MESSAGE_EVENT_KIND)
        .filter_map(
            |event| match serde_json::from_value::<Message>(event.payload).ok()? {
                Message::Tool { result } => Some(result),
                _ => None,
            },
        )
        .collect()
}

struct ScriptedModel {
    responses: Mutex<VecDeque<ModelResponse>>,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
}

impl ScriptedModel {
    fn new(
        responses: impl IntoIterator<Item = ModelResponse>,
        requests: Arc<Mutex<Vec<ModelRequest>>>,
    ) -> Self {
        Self {
            responses: Mutex::new(responses.into_iter().collect()),
            requests,
        }
    }
}

impl Model for ScriptedModel {
    fn stream(
        &self,
        request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> ModelEventStream<'_> {
        self.requests.lock().expect("requests").push(request);
        let response = self
            .responses
            .lock()
            .expect("responses")
            .pop_front()
            .ok_or_else(|| ModelError::new("scripted model ran out of responses"));
        stream::once(async move { response.map(|response| ModelEvent::Completed { response }) })
            .boxed()
    }
}
