use std::{
    collections::{BTreeMap, VecDeque},
    num::NonZeroU32,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use futures_util::{StreamExt as _, stream};
use renoa_agent::{
    AssistantContent, AssistantMetadata, BoxFuture, ContentBlock, Message, Model, ModelError,
    ModelEvent, ModelEventStream, ModelRequest, ModelResponse, StopReason, Tool, ToolCall,
    ToolError, ToolOutput, ToolSpec, ToolUpdates,
};
use renoa_agent_loop::{
    AgentCommand, AgentLoopConfig, AgentToolBinding, CodeCallOutcome, CodeModeBinding, CodeStep,
    CodeStepOutput, CodeStepRequest, ContextBinding, ModelBinding, build_runtime_with_code_mode,
};
use renoa_kernel::{
    AgentId, Command, CommandId, DriveResult, EffectRecovery, EffectStatus, EventCursor, Kernel,
    OperationOutcome, SessionId,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::{EvaluationError, MontyEvaluator};

#[test]
fn rejects_an_unpinned_worker_before_host_state_is_created() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let worker = directory.path().join("wrong-worker");
    std::fs::write(&worker, b"not the exact Monty binary").expect("write fixture");
    assert!(MontyEvaluator::new(&worker).is_err());
}

#[tokio::test]
async fn exact_worker_suspends_parallel_calls_and_restores_into_a_fresh_pool() {
    let Some(worker) = std::env::var_os("RENOA_TEST_MONTY_WORKER").map(PathBuf::from) else {
        return;
    };
    let first = MontyEvaluator::new(&worker).expect("verify exact worker");
    let start = first.evaluate(CodeStepRequest {
        run_id: "test-parallel".to_owned(),
        step: CodeStep::Start {
            source: "import asyncio\nresults = await asyncio.gather(plugin('mcp:first', {'n': 1}), plugin('mcp:second', {'n': 2}))\nresults".to_owned(),
        },
    }).await.expect("evaluate start");
    let CodeStepOutput::Suspended { snapshot, calls } = start else {
        panic!("parallel plugin calls did not suspend")
    };
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].reference, "mcp:first");
    assert_eq!(calls[1].reference, "mcp:second");
    assert_ne!(calls[0].call_id, calls[1].call_id);
    let mut results = BTreeMap::new();
    results.insert(
        calls[1].call_id.to_string(),
        CodeCallOutcome::Value {
            value: json!({"value": "second"}),
        },
    );
    results.insert(
        calls[0].call_id.to_string(),
        CodeCallOutcome::Value {
            value: json!({"value": "first"}),
        },
    );
    let second = MontyEvaluator::new(&worker).expect("fresh worker pool");
    let completed = second
        .evaluate(CodeStepRequest {
            run_id: "test-parallel".to_owned(),
            step: CodeStep::Resume { snapshot, results },
        })
        .await
        .expect("restore and resume");
    assert_eq!(
        completed,
        CodeStepOutput::Completed {
            result: json!([{"value": "first"}, {"value": "second"}]),
            is_error: false,
        }
    );
}

#[tokio::test]
async fn exact_worker_resumes_dependent_mcp_waves_across_fresh_pools() {
    let Some(worker) = std::env::var_os("RENOA_TEST_MONTY_WORKER").map(PathBuf::from) else {
        return;
    };
    let source = "first = await plugin('mcp:first', {'seed': 1})\nsecond = await plugin('mcp:second', {'from': first['value']})\nsecond";
    let first = MontyEvaluator::new(&worker).expect("verify exact worker");
    let start = first
        .evaluate(CodeStepRequest {
            run_id: "test-dependent".to_owned(),
            step: CodeStep::Start {
                source: source.to_owned(),
            },
        })
        .await
        .expect("first wave");
    let CodeStepOutput::Suspended {
        snapshot: first_snapshot,
        calls: first_calls,
    } = start
    else {
        panic!("first plugin call did not suspend")
    };
    assert_eq!(first_calls.len(), 1);
    assert_eq!(first_calls[0].reference, "mcp:first");
    let first_results = BTreeMap::from([(
        first_calls[0].call_id.to_string(),
        CodeCallOutcome::Value {
            value: json!({"value": "from-first"}),
        },
    )]);
    let second = MontyEvaluator::new(&worker).expect("fresh second pool");
    let next = second
        .evaluate(CodeStepRequest {
            run_id: "test-dependent".to_owned(),
            step: CodeStep::Resume {
                snapshot: first_snapshot,
                results: first_results,
            },
        })
        .await
        .expect("second wave");
    let CodeStepOutput::Suspended {
        snapshot: second_snapshot,
        calls: second_calls,
    } = next
    else {
        panic!("dependent plugin call did not suspend")
    };
    assert_eq!(second_calls.len(), 1);
    assert_eq!(second_calls[0].reference, "mcp:second");
    assert_eq!(second_calls[0].arguments, json!({"from": "from-first"}));
    let second_results = BTreeMap::from([(
        second_calls[0].call_id.to_string(),
        CodeCallOutcome::Value {
            value: json!({"value": "done"}),
        },
    )]);
    let third = MontyEvaluator::new(&worker).expect("fresh third pool");
    let completed = third
        .evaluate(CodeStepRequest {
            run_id: "test-dependent".to_owned(),
            step: CodeStep::Resume {
                snapshot: second_snapshot,
                results: second_results,
            },
        })
        .await
        .expect("completed script");
    assert_eq!(
        completed,
        CodeStepOutput::Completed {
            result: json!({"value": "done"}),
            is_error: false,
        }
    );
}

#[tokio::test]
async fn exact_worker_resolves_separately_awaited_futures() {
    let Some(worker) = std::env::var_os("RENOA_TEST_MONTY_WORKER").map(PathBuf::from) else {
        return;
    };
    let evaluator = MontyEvaluator::new(&worker).expect("verify exact worker");
    let output = evaluator
        .evaluate(CodeStepRequest {
            run_id: "test-separate-awaits".to_owned(),
            step: CodeStep::Start {
                source: "first = plugin('mcp:first', {})\nsecond = plugin('mcp:second', {})\na = await first\nb = await second\n[a, b]".to_owned(),
            },
        })
        .await
        .expect("separately awaited calls");
    let CodeStepOutput::Suspended { calls, .. } = output else {
        panic!("separately awaited calls did not suspend")
    };
    assert_eq!(calls.len(), 2);
}

#[tokio::test]
async fn exact_worker_does_not_silently_drop_unawaited_mcp_calls() {
    let Some(worker) = std::env::var_os("RENOA_TEST_MONTY_WORKER").map(PathBuf::from) else {
        return;
    };
    let evaluator = MontyEvaluator::new(&worker).expect("verify exact worker");
    let result = evaluator
        .evaluate(CodeStepRequest {
            run_id: "test-unawaited".to_owned(),
            step: CodeStep::Start {
                source: "plugin('mcp:orphan', {})\n'finished'".to_owned(),
            },
        })
        .await;
    assert!(
        matches!(result, Err(EvaluationError::User(message)) if message.contains("must be awaited"))
    );
}

#[tokio::test]
async fn exact_worker_runs_parallel_mcp_effects_through_the_kernel() {
    let Some(worker) = std::env::var_os("RENOA_TEST_MONTY_WORKER").map(PathBuf::from) else {
        return;
    };
    let directory = tempfile::tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let agent = AgentId::new();
    let session = SessionId::new();
    kernel.create_agent(agent).expect("create agent");
    kernel
        .create_session(session, agent)
        .expect("create session");
    let source = "import asyncio\nresults = await asyncio.gather(plugin('mcp:first', {'n': 1}), plugin('mcp:second', {'n': 2}))\n[results[0]['content'][0]['text'], results[1]['content'][0]['text']]";
    let model = Arc::new(EndToEndModel {
        responses: Mutex::new(VecDeque::from([
            ModelResponse {
                content: vec![AssistantContent::tool_call(ToolCall {
                    id: "outer".to_owned(),
                    name: "code_mode".to_owned(),
                    arguments: json!({"source": source}),
                    thought_signature: None,
                    namespace: None,
                })],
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
    });
    let runtime = build_runtime_with_code_mode(
        AgentLoopConfig::new(
            "Use Code Mode",
            NonZeroU32::new(3).expect("nonzero"),
            NonZeroU32::new(3).expect("nonzero"),
        ),
        ContextBinding::full_history(),
        ModelBinding::new("scripted-v1", model, EffectRecovery::SafeToReplay),
        Vec::new(),
        CodeModeBinding::new(
            MontyEvaluator::revision(),
            Arc::new(MontyEvaluator::new(&worker).expect("pinned worker")),
            AgentToolBinding::new(
                "test-mcp-v1",
                Arc::new(EndToEndMcpTool),
                EffectRecovery::NeverReplay,
            ),
        ),
    )
    .expect("build runtime");
    let operation = kernel
        .submit(
            session,
            Command::new(
                CommandId::new(),
                serde_json::to_value(AgentCommand::text("Use both plugin tools."))
                    .expect("command"),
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
    assert_eq!(snapshot.operations[0].effect_batches.len(), 5);
    assert_eq!(snapshot.operations[0].effect_batches[2].effects.len(), 2);
    let messages = kernel
        .events_after(session, EventCursor::START)
        .expect("events")
        .events
        .into_iter()
        .map(|event| serde_json::from_value::<Message>(event.payload).expect("message"))
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 4);
    let Message::Tool { result } = &messages[2] else {
        panic!("outer Code Mode result is missing")
    };
    assert_eq!(result.call_id, "outer");
    assert!(!result.is_error);
    assert_eq!(
        result.content,
        vec![ContentBlock::text("[\"mcp:first\",\"mcp:second\"]")]
    );
}

struct EndToEndModel {
    responses: Mutex<VecDeque<ModelResponse>>,
}

impl Model for EndToEndModel {
    fn stream(
        &self,
        _request: ModelRequest,
        _cancellation: CancellationToken,
    ) -> ModelEventStream<'_> {
        let response = self
            .responses
            .lock()
            .expect("model responses")
            .pop_front()
            .ok_or_else(|| ModelError::new("model was called too many times"));
        stream::once(async move { response.map(|response| ModelEvent::Completed { response }) })
            .boxed()
    }
}

struct EndToEndMcpTool;

impl Tool for EndToEndMcpTool {
    fn spec(&self) -> &ToolSpec {
        static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
        SPEC.get_or_init(|| ToolSpec {
            name: "tool_execute".to_owned(),
            description: "plugin fixture".to_owned(),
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
                .expect("plugin reference");
            Ok(ToolOutput {
                content: vec![ContentBlock::text(reference)],
                details: None,
                is_error: false,
                closing: None,
            })
        })
    }
}

#[tokio::test]
async fn exact_worker_injects_globals_for_automation_check_scripts() {
    let Some(worker) = std::env::var_os("RENOA_TEST_MONTY_WORKER").map(PathBuf::from) else {
        return;
    };
    let evaluator = MontyEvaluator::new(&worker).expect("verify exact worker");
    let out = evaluator
        .evaluate_with_globals(
            CodeStepRequest {
                run_id: "test-globals".to_owned(),
                step: CodeStep::Start {
                    source: "{'wake': state['n'] == 1 and now_ms == 1234, 'state': {'n': state['n'] + 1}}".to_owned(),
                },
            },
            &[
                ("state".to_owned(), json!({"n": 1})),
                ("now_ms".to_owned(), json!(1234)),
            ],
            &CancellationToken::new(),
        )
        .await
        .expect("evaluate with globals");
    assert_eq!(
        out,
        CodeStepOutput::Completed {
            result: json!({"wake": true, "state": {"n": 2}}),
            is_error: false,
        }
    );
}

#[test]
fn revision_pins_monty_1_7_0_and_binary_hash() {
    assert_eq!(
        MontyEvaluator::revision(),
        "monty-pool/1.7.0/binary-8b82cdca3d0caf1be04df071f4fa349e7d033cff83393cc7fc850ac2b59fd4ba/limits-v2/resume-v2"
    );
}

#[tokio::test]
async fn exact_worker_supports_1_7_stdlib_and_rejects_unconverted_decimal() {
    let Some(worker) = std::env::var_os("RENOA_TEST_MONTY_WORKER").map(PathBuf::from) else {
        return;
    };
    let evaluator = MontyEvaluator::new(&worker).expect("verify exact worker");
    let source = "\
import csv, hashlib, statistics
from decimal import Decimal
rows = list(csv.reader(['k,v', 'a,1']))
{
    'sum': str(Decimal('0.1') + Decimal('0.2')),
    'mean': statistics.mean([10, 20, 30]),
    'rows': rows,
    'sha256': hashlib.sha256(b'renoa').hexdigest(),
}";
    let out = evaluator
        .evaluate(CodeStepRequest {
            run_id: "test-stdlib-1-7".to_owned(),
            step: CodeStep::Start {
                source: source.to_owned(),
            },
        })
        .await
        .expect("evaluate 1.7 stdlib");
    assert_eq!(
        out,
        CodeStepOutput::Completed {
            result: json!({
                "sum": "0.3",
                "mean": 20,
                "rows": [["k", "v"], ["a", "1"]],
                "sha256": "eeef89c5ee86d8d234d539d2d0c1d5e8509d412ca4399fc10aeecdc3e2dc5536",
            }),
            is_error: false,
        }
    );

    let raw_decimal = evaluator
        .evaluate(CodeStepRequest {
            run_id: "test-raw-decimal".to_owned(),
            step: CodeStep::Start {
                source: "from decimal import Decimal\nDecimal('0.3')".to_owned(),
            },
        })
        .await;
    assert!(
        matches!(raw_decimal, Err(EvaluationError::User(ref message)) if message.contains("Decimal")),
        "unexpected raw Decimal outcome: {raw_decimal:?}"
    );
}

#[tokio::test]
async fn exact_worker_rejects_dag_expansion_and_spoofed_dict_class() {
    let Some(worker) = std::env::var_os("RENOA_TEST_MONTY_WORKER").map(PathBuf::from) else {
        return;
    };
    let evaluator = MontyEvaluator::new(&worker).expect("verify exact worker");

    let dag = evaluator
        .evaluate(CodeStepRequest {
            run_id: "test-dag-bomb".to_owned(),
            step: CodeStep::Start {
                source: "x = [1] * 10\nfor _ in range(15):\n    x = [x] * 10\nx".to_owned(),
            },
        })
        .await;
    assert!(
        matches!(dag, Err(EvaluationError::User(ref message)) if message.contains("size limit")),
        "unexpected DAG outcome: {dag:?}"
    );

    let repeated_str = evaluator
        .evaluate(CodeStepRequest {
            run_id: "test-repeated-str".to_owned(),
            step: CodeStep::Start {
                source: "s = 'a' * 100000\n[s] * 20".to_owned(),
            },
        })
        .await;
    assert!(
        matches!(repeated_str, Err(EvaluationError::User(ref message)) if message.contains("size limit")),
        "unexpected repeated string outcome: {repeated_str:?}"
    );

    let spoofed_dict = evaluator
        .evaluate(CodeStepRequest {
            run_id: "test-spoofed-dict".to_owned(),
            step: CodeStep::Start {
                source: "class dict:\n    def __init__(self):\n        self.a = 1\ndict()"
                    .to_owned(),
            },
        })
        .await;
    assert!(
        matches!(
            spoofed_dict,
            Err(EvaluationError::User(ref message))
                if message.contains("cannot cross the Code Mode JSON boundary")
        ),
        "unexpected spoofed dict outcome: {spoofed_dict:?}"
    );

    let corrupt_snapshot = evaluator
        .evaluate(CodeStepRequest {
            run_id: "test-corrupt-snapshot".to_owned(),
            step: CodeStep::Resume {
                snapshot: base64::Engine::encode(
                    &base64::engine::general_purpose::STANDARD,
                    b"not-a-monty-dump",
                ),
                results: BTreeMap::new(),
            },
        })
        .await;
    assert!(
        matches!(
            corrupt_snapshot,
            Err(EvaluationError::Infrastructure(ref message))
                if message.contains("could not be restored")
        ),
        "unexpected corrupt snapshot outcome: {corrupt_snapshot:?}"
    );
}

#[tokio::test]
async fn exact_worker_resumes_mixed_value_and_error_futures() {
    let Some(worker) = std::env::var_os("RENOA_TEST_MONTY_WORKER").map(PathBuf::from) else {
        return;
    };
    let source = "\
f1 = plugin('mcp:first', {'n': 1})
f2 = plugin('mcp:second', {'n': 2})
first = await f1
try:
    await f2
    second_is_runtime_error = False
    second_error = ''
except RuntimeError as exc:
    second_is_runtime_error = True
    second_error = str(exc)
{
    'first': first,
    'second_is_runtime_error': second_is_runtime_error,
    'second_error': second_error,
}";
    let first_pool = MontyEvaluator::new(&worker).expect("verify exact worker");
    let start = first_pool
        .evaluate(CodeStepRequest {
            run_id: "test-mixed-resume".to_owned(),
            step: CodeStep::Start {
                source: source.to_owned(),
            },
        })
        .await
        .expect("evaluate start");
    let CodeStepOutput::Suspended { snapshot, calls } = start else {
        panic!("mixed future calls did not suspend")
    };
    assert_eq!(calls.len(), 2);
    let results = BTreeMap::from([
        (
            calls[0].call_id.to_string(),
            CodeCallOutcome::Value {
                value: json!({"ok": 1}),
            },
        ),
        (
            calls[1].call_id.to_string(),
            CodeCallOutcome::Error {
                message: "Plugin call `mcp:second` ended with an unknown outcome.".to_owned(),
            },
        ),
    ]);
    let second_pool = MontyEvaluator::new(&worker).expect("fresh pool");
    let completed = second_pool
        .evaluate(CodeStepRequest {
            run_id: "test-mixed-resume".to_owned(),
            step: CodeStep::Resume { snapshot, results },
        })
        .await
        .expect("resume mixed futures");
    assert_eq!(
        completed,
        CodeStepOutput::Completed {
            result: json!({
                "first": {"ok": 1},
                "second_is_runtime_error": true,
                "second_error": "Plugin call `mcp:second` ended with an unknown outcome.",
            }),
            is_error: false,
        }
    );
}

struct PartialUnknownMcpTool {
    second_dispatches: Arc<AtomicUsize>,
}

impl Tool for PartialUnknownMcpTool {
    fn spec(&self) -> &ToolSpec {
        static SPEC: std::sync::OnceLock<ToolSpec> = std::sync::OnceLock::new();
        SPEC.get_or_init(|| ToolSpec {
            name: "tool_execute".to_owned(),
            description: "partial unknown plugin fixture".to_owned(),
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
            let reference = call.arguments["reference"]
                .as_str()
                .expect("plugin reference");
            if reference == "mcp:second" {
                second_dispatches.fetch_add(1, Ordering::SeqCst);
                Err(ToolError::outcome_unknown("response dropped"))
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

fn tool_json_payload(message: &Message, expect_error: bool) -> serde_json::Value {
    let Message::Tool { result } = message else {
        panic!("expected tool message, got {message:?}");
    };
    assert_eq!(result.is_error, expect_error);
    let [ContentBlock::Text { text }] = result.content.as_slice() else {
        panic!("expected single text block");
    };
    serde_json::from_str(text).expect("json tool payload")
}

fn code_mode_call_response(id: &str, source: &str) -> ModelResponse {
    ModelResponse {
        content: vec![AssistantContent::tool_call(ToolCall {
            id: id.to_owned(),
            name: "code_mode".to_owned(),
            arguments: json!({"source": source}),
            thought_signature: None,
            namespace: None,
        })],
        stop_reason: StopReason::ToolUse,
        usage: None,
        metadata: AssistantMetadata::default(),
    }
}

const CAUGHT_UNKNOWN_SCRIPT: &str = "\
f1 = plugin('mcp:first', {'n': 1})
f2 = plugin('mcp:second', {'n': 2})
first = await f1
try:
    await f2
    second_is_error, second_text = False, ''
except RuntimeError as exc:
    second_is_error, second_text = True, str(exc)
{'first': first['content'][0]['text'], 'second_is_error': second_is_error, 'second_text': second_text}";

const UNCAUGHT_UNKNOWN_SCRIPT: &str = "import asyncio\nawait asyncio.gather(plugin('mcp:first', {'n': 1}), plugin('mcp:second', {'n': 2}))";

fn assert_unknown_worker_messages(messages: &[Message]) {
    let caught = tool_json_payload(&messages[2], false);
    assert_eq!(caught["first"], json!("mcp:first"));
    assert_eq!(caught["second_is_error"], json!(true));
    assert!(
        caught["second_text"]
            .as_str()
            .expect("second_text")
            .contains("unknown outcome")
    );
    let uncaught = tool_json_payload(&messages[4], true);
    assert!(
        uncaught["error"]
            .as_str()
            .expect("error string")
            .contains("unknown outcome")
    );
    let completed = uncaught["completed_calls"].as_array().expect("completed");
    assert_eq!(completed.len(), 2);
    assert_eq!(completed[0]["tool"], json!("mcp:first"));
    assert_eq!(completed[0]["status"], json!("ok"));
    assert_eq!(completed[1]["tool"], json!("mcp:second"));
    assert_eq!(completed[1]["status"], json!("outcome_unknown"));
}

#[tokio::test]
async fn exact_worker_survives_unknown_mcp_child_through_the_kernel() {
    let Some(worker) = std::env::var_os("RENOA_TEST_MONTY_WORKER").map(PathBuf::from) else {
        return;
    };
    let directory = tempfile::tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let agent = AgentId::new();
    let session = SessionId::new();
    kernel.create_agent(agent).expect("create agent");
    kernel
        .create_session(session, agent)
        .expect("create session");
    let model = Arc::new(EndToEndModel {
        responses: Mutex::new(VecDeque::from([
            code_mode_call_response("outer-caught", CAUGHT_UNKNOWN_SCRIPT),
            code_mode_call_response("outer-uncaught", UNCAUGHT_UNKNOWN_SCRIPT),
            ModelResponse {
                content: vec![AssistantContent::text("Recovered in Python")],
                stop_reason: StopReason::Stop,
                usage: None,
                metadata: AssistantMetadata::default(),
            },
        ])),
    });
    let second_dispatches = Arc::new(AtomicUsize::new(0));
    let runtime = build_runtime_with_code_mode(
        AgentLoopConfig::new(
            "Use Code Mode",
            NonZeroU32::new(4).expect("nonzero"),
            NonZeroU32::new(4).expect("nonzero"),
        ),
        ContextBinding::full_history(),
        ModelBinding::new("scripted-v1", model, EffectRecovery::SafeToReplay),
        Vec::new(),
        CodeModeBinding::new(
            MontyEvaluator::revision(),
            Arc::new(MontyEvaluator::new(&worker).expect("pinned worker")),
            AgentToolBinding::new(
                "test-mcp-v1",
                Arc::new(PartialUnknownMcpTool {
                    second_dispatches: Arc::clone(&second_dispatches),
                }),
                EffectRecovery::NeverReplay,
            ),
        ),
    )
    .expect("build runtime");
    let operation = kernel
        .submit(
            session,
            Command::new(
                CommandId::new(),
                serde_json::to_value(AgentCommand::text("Survive unknown plugin."))
                    .expect("command"),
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
    assert_eq!(second_dispatches.load(Ordering::SeqCst), 2);
    let snapshot = kernel.inspect(session).expect("inspect");
    let caught_wave = &snapshot.operations[0].effect_batches[2].effects;
    assert_eq!(caught_wave[0].status, EffectStatus::Settled);
    assert_eq!(caught_wave[1].status, EffectStatus::OutcomeUnknown);
    assert_eq!(caught_wave[1].dispatch_count, 1);

    let messages: Vec<Message> = kernel
        .events_after(session, EventCursor::START)
        .expect("events")
        .events
        .into_iter()
        .map(|event| serde_json::from_value(event.payload).expect("message"))
        .collect();
    assert_unknown_worker_messages(&messages);
}
