use std::{collections::BTreeMap, num::NonZeroU32, sync::Arc};

use renoa_agent::{ContentBlock, Message, ModelRequest, ToolCall, ToolSpec};
use renoa_kernel::{
    AgentId, CancellationInput, Command, CommandId, EffectBatchFacts, EffectBatchId, EffectFact,
    EffectId, EffectOutcome, EffectRecovery, LoopDecision, LoopInput, LoopPlugin, NewEvent,
    OperationId, RuntimeManifest, SessionId, SettledEffect, SettledEffectBatch, UnknownEffectInput,
    UnsettledEffect,
};
use serde_json::json;

use super::{AgentLoop, COMPACTION_EFFECT_BINDING, LoopCodeMode, LoopTool, MODEL_EFFECT_BINDING};
use crate::{
    AgentCommand, AgentLoopConfig, FullHistoryStrategy, MESSAGE_EVENT_KIND, ToolConcurrency,
    code_mode::{
        CODE_STEP_EFFECT_BINDING, CodeCallBatch, CodePluginCall, CodeRun, CodeStep,
        CodeStepRequest, nested_tool_call, spec as code_mode_spec,
    },
    format::{CompactionUsage, LoopPhase, checkpoint, digest_json_value},
    pending_tools::{ActiveToolBatch, PendingToolCalls},
};

#[test]
fn definite_tool_adapter_failure_balances_the_assistant_calls() {
    let first = call("first");
    let second = call("second");
    let binding = "renoa.agent.tool/test";
    let loop_plugin = AgentLoop::new(
        AgentLoopConfig::new(
            "test",
            NonZeroU32::new(2).expect("nonzero"),
            NonZeroU32::new(2).expect("nonzero"),
        ),
        Arc::new(FullHistoryStrategy),
        EffectRecovery::SafeToReplay,
        vec![LoopTool {
            spec: ToolSpec {
                name: "test".to_owned(),
                description: "test".to_owned(),
                input_schema: json!({"type": "object"}),
            },
            effect_binding: binding.to_owned(),
            recovery: EffectRecovery::NeverReplay,
            concurrency: ToolConcurrency::Exclusive,
        }],
        None,
    );
    let input = LoopInput {
        agent_id: AgentId::new(),
        session_id: SessionId::new(),
        operation_id: OperationId::new(),
        runtime_manifest: RuntimeManifest {
            loop_binding: "test".to_owned(),
            loop_revision: "test".to_owned(),
            checkpoint_schema_version: 7,
            effect_bindings: BTreeMap::from([(binding.to_owned(), "test".to_owned())]),
            config_digest: "test".to_owned(),
        },
        command: Command::new(
            CommandId::new(),
            serde_json::to_value(AgentCommand::text("test")).expect("command"),
        ),
        events: Vec::new(),
        steers: Vec::new(),
        checkpoint: Some(
            checkpoint(LoopPhase::AwaitingTool {
                model_turns: 1,
                batch: ActiveToolBatch::new(vec![first.clone()], [second.clone()].into())
                    .expect("active batch"),
            })
            .expect("checkpoint"),
        ),
        effect_batch: Some(SettledEffectBatch {
            batch_id: EffectBatchId::new(),
            effects: vec![SettledEffect {
                effect_id: EffectId::new(),
                binding: binding.to_owned(),
                binding_revision: "test".to_owned(),
                request: serde_json::to_value(&first).expect("request"),
                outcome: EffectOutcome::Failure {
                    message: "adapter could not encode its result".to_owned(),
                },
            }],
        }),
    };

    let LoopDecision::Fail { events, reason, .. } =
        loop_plugin.decide(input).expect("definite failure")
    else {
        panic!("expected terminal failure");
    };
    assert_eq!(reason, "adapter could not encode its result");
    let expected = [
        (
            first,
            "Tool execution ended without a model-visible result.",
        ),
        (
            second,
            "Tool call was not run because an earlier tool failed.",
        ),
    ]
    .into_iter()
    .map(|(call, message)| {
        NewEvent::new(
            MESSAGE_EVENT_KIND,
            serde_json::to_value(Message::Tool {
                result: renoa_agent::ToolResult {
                    call_id: call.id,
                    name: call.name,
                    content: vec![ContentBlock::text(message)],
                    details: None,
                    is_error: true,
                    closing: None,
                },
            })
            .expect("message"),
        )
    })
    .collect::<Vec<_>>();
    assert_eq!(events, expected);
}

fn call(id: &str) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: "test".to_owned(),
        arguments: json!({}),
        thought_signature: None,
        namespace: None,
    }
}

fn tamper_loop_plugin() -> AgentLoop {
    AgentLoop::new(
        AgentLoopConfig::new(
            "test",
            NonZeroU32::new(2).expect("nonzero"),
            NonZeroU32::new(2).expect("nonzero"),
        ),
        Arc::new(FullHistoryStrategy),
        EffectRecovery::SafeToReplay,
        Vec::new(),
        Some(LoopCodeMode {
            spec: code_mode_spec(),
            nested_name: "tool_execute".to_owned(),
            nested_binding: "renoa.agent.tool/tool_execute".to_owned(),
            nested_recovery: EffectRecovery::NeverReplay,
        }),
    )
}

#[test]
fn digest_checkpoints_reject_tampered_effect_requests_across_settle_cancel_and_abandon() {
    let op_id = OperationId::new();
    let manifest = test_manifest("20", 7);
    let cmd = text_command("test");
    let loop_plugin = tamper_loop_plugin();

    let (code_cp, tampered_step) = tampered_code_step_case(op_id);
    let (compaction_cp, tampered_compaction) = tampered_compaction_case();
    let (model_cp, tampered_model) = tampered_model_case();

    let fixture = TamperFixture {
        loop_plugin: &loop_plugin,
        agent_id: AgentId::new(),
        session_id: SessionId::new(),
        op_id,
        manifest: &manifest,
        cmd: &cmd,
    };
    for (label, cp, binding, tampered_req) in [
        (
            "code_step",
            code_cp,
            CODE_STEP_EFFECT_BINDING,
            tampered_step,
        ),
        (
            "compaction",
            compaction_cp,
            COMPACTION_EFFECT_BINDING,
            tampered_compaction,
        ),
        ("model", model_cp, MODEL_EFFECT_BINDING, tampered_model),
    ] {
        fixture.assert_rejected(label, cp, binding, tampered_req);
    }
}

fn tampered_code_step_case(op_id: OperationId) -> (renoa_kernel::Checkpoint, serde_json::Value) {
    let code_call = ToolCall {
        id: "cm-call".to_owned(),
        name: "code_mode".to_owned(),
        arguments: json!({ "source": "return 1" }),
        thought_signature: None,
        namespace: None,
    };
    let run = CodeRun::new(op_id, 1, &code_call);
    let original = serde_json::to_value(CodeStepRequest {
        run_id: run.run_id.clone(),
        step: CodeStep::Start {
            source: "return 1".to_owned(),
        },
    })
    .expect("encode original step");
    let tampered = serde_json::to_value(CodeStepRequest {
        run_id: run.run_id.clone(),
        step: CodeStep::Start {
            source: "return 2".to_owned(),
        },
    })
    .expect("encode tampered step");
    let cp = checkpoint(LoopPhase::AwaitingCodeStep {
        model_turns: 1,
        pending: PendingToolCalls::new(vec![code_call]).expect("pending"),
        run,
        request_digest: digest_json_value(&original),
    })
    .expect("code checkpoint");
    (cp, tampered)
}

fn tampered_compaction_case() -> (renoa_kernel::Checkpoint, serde_json::Value) {
    let original = serde_json::to_value(ModelRequest {
        system_prompt: "summarize".to_owned(),
        messages: vec![Message::user_text("original")],
        tools: Vec::new(),
    })
    .expect("encode original compaction");
    let tampered = serde_json::to_value(ModelRequest {
        system_prompt: "summarize".to_owned(),
        messages: vec![Message::user_text("tampered")],
        tools: Vec::new(),
    })
    .expect("encode tampered compaction");
    let cp = checkpoint(LoopPhase::AwaitingCompaction {
        model_turns: 1,
        covered_through_sequence: 0,
        request_digest: digest_json_value(&original),
        max_attempts: NonZeroU32::new(2).expect("nonzero"),
        attempt: NonZeroU32::MIN,
        prior_usage: CompactionUsage::None,
    })
    .expect("compaction checkpoint");
    (cp, tampered)
}

fn tampered_model_case() -> (renoa_kernel::Checkpoint, serde_json::Value) {
    let original = serde_json::to_value(ModelRequest {
        system_prompt: "test".to_owned(),
        messages: vec![Message::user_text("original")],
        tools: Vec::new(),
    })
    .expect("encode original model");
    let tampered = serde_json::to_value(ModelRequest {
        system_prompt: "test".to_owned(),
        messages: vec![Message::user_text("tampered")],
        tools: Vec::new(),
    })
    .expect("encode tampered model");
    let cp = checkpoint(LoopPhase::AwaitingModel {
        model_turns: 1,
        request_digest: digest_json_value(&original),
    })
    .expect("model checkpoint");
    (cp, tampered)
}

fn named_call(id: &str, name: &str) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: json!({}),
        thought_signature: None,
        namespace: None,
    }
}

fn test_manifest(revision: &str, schema_version: u32) -> RuntimeManifest {
    RuntimeManifest {
        loop_binding: "test".to_owned(),
        loop_revision: revision.to_owned(),
        checkpoint_schema_version: schema_version,
        effect_bindings: BTreeMap::new(),
        config_digest: "test".to_owned(),
    }
}

fn text_command(text: &str) -> Command {
    Command::new(
        CommandId::new(),
        serde_json::to_value(AgentCommand::text(text)).expect("command"),
    )
}

fn parallel_test_loop() -> AgentLoop {
    AgentLoop::new(
        AgentLoopConfig::new(
            "test",
            NonZeroU32::new(4).expect("nonzero"),
            NonZeroU32::new(4).expect("nonzero"),
        ),
        Arc::new(FullHistoryStrategy),
        EffectRecovery::SafeToReplay,
        vec![
            LoopTool {
                spec: ToolSpec {
                    name: "read".to_owned(),
                    description: "read".to_owned(),
                    input_schema: json!({"type": "object"}),
                },
                effect_binding: "renoa.agent.tool/read".to_owned(),
                recovery: EffectRecovery::SafeToReplay,
                concurrency: ToolConcurrency::ParallelSafe,
            },
            LoopTool {
                spec: ToolSpec {
                    name: "write".to_owned(),
                    description: "write".to_owned(),
                    input_schema: json!({"type": "object"}),
                },
                effect_binding: "renoa.agent.tool/write".to_owned(),
                recovery: EffectRecovery::NeverReplay,
                concurrency: ToolConcurrency::Exclusive,
            },
        ],
        None,
    )
}

fn ok_tool_result_value(call: &ToolCall, text: &str) -> serde_json::Value {
    serde_json::to_value(renoa_agent::ToolResult {
        call_id: call.id.clone(),
        name: call.name.clone(),
        content: vec![ContentBlock::text(text)],
        details: None,
        is_error: false,
        closing: None,
    })
    .expect("result")
}

#[test]
fn exclusive_tool_in_parallel_batch_checkpoint_is_rejected() {
    let loop_plugin = parallel_test_loop();
    let tampered = loop_plugin
        .decide(LoopInput {
            agent_id: AgentId::new(),
            session_id: SessionId::new(),
            operation_id: OperationId::new(),
            runtime_manifest: test_manifest("20", 7),
            command: text_command("test"),
            events: Vec::new(),
            steers: Vec::new(),
            checkpoint: Some(
                checkpoint(LoopPhase::AwaitingTool {
                    model_turns: 1,
                    batch: ActiveToolBatch::new(
                        vec![named_call("r1", "read"), named_call("w1", "write")],
                        [].into(),
                    )
                    .expect("batch"),
                })
                .expect("cp"),
            ),
            effect_batch: None,
        })
        .expect_err("exclusive tool in parallel batch must fail closed");
    assert!(
        tampered.message().contains("exclusive tool"),
        "{}",
        tampered.message()
    );

    let bad_cp = checkpoint(LoopPhase::AwaitingTool {
        model_turns: 1,
        batch: ActiveToolBatch::new(
            vec![named_call("r1", "read"), named_call("w1", "write")],
            [].into(),
        )
        .expect("batch"),
    })
    .expect("cp");
    let dummy_facts = EffectBatchFacts {
        batch_id: EffectBatchId::new(),
        effects: Vec::new(),
    };
    let cancel_err = loop_plugin
        .cancel_operation(CancellationInput {
            agent_id: AgentId::new(),
            session_id: SessionId::new(),
            operation_id: OperationId::new(),
            command: text_command("test"),
            events: Vec::new(),
            checkpoint: Some(bad_cp.clone()),
            effect_batch: Some(dummy_facts.clone()),
        })
        .expect_err("cancel must reject exclusive tool in parallel batch");
    assert!(cancel_err.message().contains("exclusive tool"));
    let abandon_err = loop_plugin
        .abandon_unknown_effect(UnknownEffectInput {
            agent_id: AgentId::new(),
            session_id: SessionId::new(),
            operation_id: OperationId::new(),
            command: text_command("test"),
            events: Vec::new(),
            checkpoint: bad_cp,
            effect_batch: dummy_facts,
        })
        .expect_err("abandon must reject exclusive tool in parallel batch");
    assert!(abandon_err.message().contains("exclusive tool"));
}

#[test]
fn parallel_batch_partial_adapter_failure_preserves_succeeded_siblings() {
    let read_1 = named_call("r1", "read");
    let read_2 = named_call("r2", "read");
    let read_3 = named_call("r3", "read");
    let write_1 = named_call("w1", "write");
    let loop_plugin = parallel_test_loop();
    let decision = loop_plugin
        .decide(LoopInput {
            agent_id: AgentId::new(),
            session_id: SessionId::new(),
            operation_id: OperationId::new(),
            runtime_manifest: test_manifest("20", 7),
            command: text_command("test"),
            events: Vec::new(),
            steers: Vec::new(),
            checkpoint: Some(
                checkpoint(LoopPhase::AwaitingTool {
                    model_turns: 1,
                    batch: ActiveToolBatch::new(
                        vec![read_1.clone(), read_2.clone(), read_3.clone()],
                        [write_1].into(),
                    )
                    .expect("batch"),
                })
                .expect("cp"),
            ),
            effect_batch: Some(SettledEffectBatch {
                batch_id: EffectBatchId::new(),
                effects: vec![
                    SettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/read".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&read_3).expect("req"),
                        outcome: EffectOutcome::Success(ok_tool_result_value(&read_3, "ok-3")),
                    },
                    SettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/read".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&read_2).expect("req"),
                        outcome: EffectOutcome::Failure {
                            message: "adapter crashed".to_owned(),
                        },
                    },
                    SettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/read".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&read_1).expect("req"),
                        outcome: EffectOutcome::Success(ok_tool_result_value(&read_1, "ok-1")),
                    },
                ],
            }),
        })
        .expect("partial failure decision");
    let LoopDecision::Fail { events, reason, .. } = decision else {
        panic!("expected Fail decision");
    };
    assert_eq!(reason, "adapter crashed");
    let expected_events = [
        ("r1", "read", "ok-1", false),
        (
            "r2",
            "read",
            "Tool execution ended without a model-visible result.",
            true,
        ),
        ("r3", "read", "ok-3", false),
        (
            "w1",
            "write",
            "Tool call was not run because an earlier tool failed.",
            true,
        ),
    ]
    .into_iter()
    .map(|(id, name, text, is_error)| {
        NewEvent::new(
            MESSAGE_EVENT_KIND,
            serde_json::to_value(Message::Tool {
                result: renoa_agent::ToolResult {
                    call_id: id.to_owned(),
                    name: name.to_owned(),
                    content: vec![ContentBlock::text(text)],
                    details: None,
                    is_error,
                    closing: None,
                },
            })
            .expect("msg"),
        )
    })
    .collect::<Vec<_>>();
    assert_eq!(events, expected_events);
}

#[test]
fn parallel_batch_closing_result_preserves_settled_results_and_waits_for_input() {
    let read_1 = named_call("r1", "read");
    let read_2 = named_call("r2", "read");
    let write_1 = named_call("w1", "write");
    let op_id = OperationId::new();
    let assistant_event = renoa_kernel::SemanticEvent {
        event_id: renoa_kernel::EventId::new(),
        operation_id: op_id,
        command_id: CommandId::new(),
        sequence: 0,
        kind: MESSAGE_EVENT_KIND.to_owned(),
        payload: serde_json::to_value(Message::Assistant {
            content: vec![
                renoa_agent::AssistantContent::tool_call(read_1.clone()),
                renoa_agent::AssistantContent::tool_call(read_2.clone()),
                renoa_agent::AssistantContent::tool_call(write_1.clone()),
            ],
            stop_reason: renoa_agent::StopReason::ToolUse,
            usage: None,
            metadata: renoa_agent::AssistantMetadata::default(),
        })
        .expect("assistant"),
    };
    let closing_result = serde_json::to_value(renoa_agent::ToolResult {
        call_id: read_2.id.clone(),
        name: read_2.name.clone(),
        content: vec![ContentBlock::text("closed")],
        details: None,
        is_error: false,
        closing: Some(renoa_agent::Closing {
            message: "Please answer.".to_owned(),
            not_run: "Skipped due to closing.".to_owned(),
        }),
    })
    .expect("closing");
    let decision = parallel_test_loop()
        .decide(LoopInput {
            agent_id: AgentId::new(),
            session_id: SessionId::new(),
            operation_id: op_id,
            runtime_manifest: test_manifest("20", 7),
            command: text_command("test"),
            events: vec![assistant_event],
            steers: Vec::new(),
            checkpoint: Some(
                checkpoint(LoopPhase::AwaitingTool {
                    model_turns: 1,
                    batch: ActiveToolBatch::new(
                        vec![read_1.clone(), read_2.clone()],
                        [write_1].into(),
                    )
                    .expect("batch"),
                })
                .expect("cp"),
            ),
            effect_batch: Some(SettledEffectBatch {
                batch_id: EffectBatchId::new(),
                effects: vec![
                    SettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/read".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&read_1).expect("req"),
                        outcome: EffectOutcome::Success(ok_tool_result_value(&read_1, "ok-1")),
                    },
                    SettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/read".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&read_2).expect("req"),
                        outcome: EffectOutcome::Success(closing_result),
                    },
                ],
            }),
        })
        .expect("closing batch decision");
    let LoopDecision::WaitForInput { events, .. } = decision else {
        panic!("expected WaitForInput");
    };
    assert_eq!(events.len(), 4);
    assert_eq!(
        events[3],
        NewEvent::new(
            MESSAGE_EVENT_KIND,
            serde_json::to_value(Message::Assistant {
                content: vec![renoa_agent::AssistantContent::Text {
                    text: "Please answer.".to_owned(),
                    signature: None,
                }],
                stop_reason: renoa_agent::StopReason::Stop,
                usage: None,
                metadata: renoa_agent::AssistantMetadata::default(),
            })
            .expect("reply"),
        )
    );
}

#[test]
fn settle_tool_batch_rejects_duplicates_missing_identity_mismatch_and_empty_closing() {
    let r1 = named_call("r1", "read");
    let r2 = named_call("r2", "read");
    let loop_plugin = parallel_test_loop();
    let cp = checkpoint(LoopPhase::AwaitingTool {
        model_turns: 1,
        batch: ActiveToolBatch::new(vec![r1.clone(), r2.clone()], [].into()).expect("batch"),
    })
    .expect("cp");
    let make_effect = |call: &ToolCall, outcome: EffectOutcome| SettledEffect {
        effect_id: EffectId::new(),
        binding: "renoa.agent.tool/read".to_owned(),
        binding_revision: "1".to_owned(),
        request: serde_json::to_value(call).expect("req"),
        outcome,
    };
    let drive_with = |effects: Vec<SettledEffect>| {
        loop_plugin.decide(LoopInput {
            agent_id: AgentId::new(),
            session_id: SessionId::new(),
            operation_id: OperationId::new(),
            runtime_manifest: test_manifest("20", 7),
            command: text_command("test"),
            events: Vec::new(),
            steers: Vec::new(),
            checkpoint: Some(cp.clone()),
            effect_batch: Some(SettledEffectBatch {
                batch_id: EffectBatchId::new(),
                effects,
            }),
        })
    };

    // Duplicate call identity in settled batch.
    let dup = drive_with(vec![
        make_effect(&r1, EffectOutcome::Success(ok_tool_result_value(&r1, "1"))),
        make_effect(&r1, EffectOutcome::Success(ok_tool_result_value(&r1, "2"))),
    ])
    .expect_err("duplicate call id must fail");
    assert!(dup.message().contains("repeats a call identity"));

    // Missing call identity (wrong count).
    let missing = drive_with(vec![make_effect(
        &r1,
        EffectOutcome::Success(ok_tool_result_value(&r1, "1")),
    )])
    .expect_err("missing call must fail");
    assert!(missing.message().contains("effect count differs"));

    // ToolResult.call_id mismatch.
    let bad_identity = drive_with(vec![
        make_effect(&r1, EffectOutcome::Success(ok_tool_result_value(&r2, "1"))),
        make_effect(&r2, EffectOutcome::Success(ok_tool_result_value(&r2, "2"))),
    ])
    .expect_err("mismatched tool result identity must fail");
    assert!(bad_identity.message().contains("tool result identity"));

    // Empty closing message fails closed.
    let blank_closing = serde_json::to_value(renoa_agent::ToolResult {
        call_id: r2.id.clone(),
        name: r2.name.clone(),
        content: vec![ContentBlock::text("closed")],
        details: None,
        is_error: false,
        closing: Some(renoa_agent::Closing {
            message: "   ".to_owned(),
            not_run: "skipped".to_owned(),
        }),
    })
    .expect("blank");
    let empty_err = drive_with(vec![
        make_effect(&r1, EffectOutcome::Success(ok_tool_result_value(&r1, "1"))),
        make_effect(&r2, EffectOutcome::Success(blank_closing)),
    ])
    .expect_err("blank closing message must fail");
    assert!(empty_err.message().contains("empty closing message"));
}

#[test]
fn multiple_closing_results_in_parallel_batch_join_messages_in_source_order() {
    let r1 = named_call("r1", "read");
    let r2 = named_call("r2", "read");
    let op_id = OperationId::new();
    let assistant_event = renoa_kernel::SemanticEvent {
        event_id: renoa_kernel::EventId::new(),
        operation_id: op_id,
        command_id: CommandId::new(),
        sequence: 0,
        kind: MESSAGE_EVENT_KIND.to_owned(),
        payload: serde_json::to_value(Message::Assistant {
            content: vec![
                renoa_agent::AssistantContent::tool_call(r1.clone()),
                renoa_agent::AssistantContent::tool_call(r2.clone()),
            ],
            stop_reason: renoa_agent::StopReason::ToolUse,
            usage: None,
            metadata: renoa_agent::AssistantMetadata::default(),
        })
        .expect("assistant"),
    };
    let closing_val = |call: &ToolCall, msg: &str| {
        serde_json::to_value(renoa_agent::ToolResult {
            call_id: call.id.clone(),
            name: call.name.clone(),
            content: vec![ContentBlock::text("ok")],
            details: None,
            is_error: false,
            closing: Some(renoa_agent::Closing {
                message: msg.to_owned(),
                not_run: "skipped".to_owned(),
            }),
        })
        .expect("closing")
    };
    let decision = parallel_test_loop()
        .decide(LoopInput {
            agent_id: AgentId::new(),
            session_id: SessionId::new(),
            operation_id: op_id,
            runtime_manifest: test_manifest("20", 7),
            command: text_command("test"),
            events: vec![assistant_event],
            steers: Vec::new(),
            checkpoint: Some(
                checkpoint(LoopPhase::AwaitingTool {
                    model_turns: 1,
                    batch: ActiveToolBatch::new(vec![r1.clone(), r2.clone()], [].into())
                        .expect("batch"),
                })
                .expect("cp"),
            ),
            effect_batch: Some(SettledEffectBatch {
                batch_id: EffectBatchId::new(),
                effects: vec![
                    SettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/read".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&r2).expect("req"),
                        outcome: EffectOutcome::Success(closing_val(&r2, "Second.")),
                    },
                    SettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/read".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&r1).expect("req"),
                        outcome: EffectOutcome::Success(closing_val(&r1, "First.")),
                    },
                ],
            }),
        })
        .expect("multi closing");
    let LoopDecision::WaitForInput { events, .. } = decision else {
        panic!("expected WaitForInput");
    };
    assert_eq!(events.len(), 3);
    assert_eq!(
        events[2],
        NewEvent::new(
            MESSAGE_EVENT_KIND,
            serde_json::to_value(Message::Assistant {
                content: vec![renoa_agent::AssistantContent::Text {
                    text: "First.\n\nSecond.".to_owned(),
                    signature: None,
                }],
                stop_reason: renoa_agent::StopReason::Stop,
                usage: None,
                metadata: renoa_agent::AssistantMetadata::default(),
            })
            .expect("reply"),
        )
    );
}

#[test]
fn abandon_unknown_tool_batch_enforces_unknown_presence_and_settled_outcomes() {
    let r1 = named_call("r1", "read");
    let r2 = named_call("r2", "read");
    let r3 = named_call("r3", "read");
    let loop_plugin = parallel_test_loop();
    let cp = checkpoint(LoopPhase::AwaitingTool {
        model_turns: 1,
        batch: ActiveToolBatch::new(vec![r1.clone(), r2.clone(), r3.clone()], [].into())
            .expect("batch"),
    })
    .expect("cp");
    let run_abandon = |facts: Vec<EffectFact>| {
        loop_plugin.abandon_unknown_effect(UnknownEffectInput {
            agent_id: AgentId::new(),
            session_id: SessionId::new(),
            operation_id: OperationId::new(),
            command: text_command("test"),
            events: Vec::new(),
            checkpoint: cp.clone(),
            effect_batch: EffectBatchFacts {
                batch_id: EffectBatchId::new(),
                effects: facts,
            },
        })
    };
    let settled = |call: &ToolCall, outcome: EffectOutcome| {
        EffectFact::Settled(SettledEffect {
            effect_id: EffectId::new(),
            binding: "renoa.agent.tool/read".to_owned(),
            binding_revision: "1".to_owned(),
            request: serde_json::to_value(call).expect("req"),
            outcome,
        })
    };
    let unknown = |call: &ToolCall| {
        EffectFact::OutcomeUnknown(UnsettledEffect {
            effect_id: EffectId::new(),
            binding: "renoa.agent.tool/read".to_owned(),
            binding_revision: "1".to_owned(),
            request: serde_json::to_value(call).expect("req"),
        })
    };

    // 1. No OutcomeUnknown child fails closed.
    let no_unknown = run_abandon(vec![
        settled(&r1, EffectOutcome::Success(ok_tool_result_value(&r1, "1"))),
        settled(&r2, EffectOutcome::Success(ok_tool_result_value(&r2, "2"))),
        settled(&r3, EffectOutcome::Success(ok_tool_result_value(&r3, "3"))),
    ])
    .expect_err("abandon without unknown child must fail");
    assert!(no_unknown.message().contains("no child with an unknown"));

    // 2. Corrupt JSON in settled child fails closed.
    let corrupt = run_abandon(vec![
        settled(&r1, EffectOutcome::Success(json!({"bad": true}))),
        unknown(&r2),
        settled(&r3, EffectOutcome::Success(ok_tool_result_value(&r3, "3"))),
    ])
    .expect_err("corrupt settled JSON must fail");
    assert!(corrupt.message().contains("tool result is invalid"));

    // 3. Settled closing is stripped, Settled failure becomes unavailable, Unknown is honest.
    let closing_ok = serde_json::to_value(renoa_agent::ToolResult {
        call_id: r1.id.clone(),
        name: r1.name.clone(),
        content: vec![ContentBlock::text("settled-1")],
        details: None,
        is_error: false,
        closing: Some(renoa_agent::Closing {
            message: "ignored".to_owned(),
            not_run: "ignored".to_owned(),
        }),
    })
    .expect("closing ok");
    let abandoned = run_abandon(vec![
        settled(&r1, EffectOutcome::Success(closing_ok)),
        settled(
            &r2,
            EffectOutcome::Failure {
                message: "boom".to_owned(),
            },
        ),
        unknown(&r3),
    ])
    .expect("valid abandonment");
    assert_eq!(abandoned.events.len(), 3);
    assert_eq!(
        abandoned.events[0],
        NewEvent::new(
            MESSAGE_EVENT_KIND,
            serde_json::to_value(Message::Tool {
                result: renoa_agent::ToolResult {
                    call_id: "r1".to_owned(),
                    name: "read".to_owned(),
                    content: vec![ContentBlock::text("settled-1")],
                    details: None,
                    is_error: false,
                    closing: None,
                },
            })
            .expect("stripped closing"),
        )
    );
}

#[test]
fn tool_concurrency_is_frozen_in_runtime_config_digest() {
    use futures_util::StreamExt;

    struct DummyModel;
    impl renoa_agent::Model for DummyModel {
        fn stream(
            &self,
            _request: ModelRequest,
            _cancellation: tokio_util::sync::CancellationToken,
        ) -> renoa_agent::ModelEventStream<'_> {
            futures_util::stream::empty().boxed()
        }
    }
    struct DummyTool(ToolSpec);
    impl renoa_agent::Tool for DummyTool {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        fn execute(
            &self,
            _call: ToolCall,
            _cancellation: tokio_util::sync::CancellationToken,
            _updates: renoa_agent::ToolUpdates,
        ) -> renoa_agent::BoxFuture<'_, Result<renoa_agent::ToolOutput, renoa_agent::ToolError>>
        {
            Box::pin(async { Err(renoa_agent::ToolError::new("unused")) })
        }
    }
    let build = |concurrency| {
        crate::build_runtime(
            AgentLoopConfig::new(
                "sys",
                NonZeroU32::new(2).expect("nz"),
                NonZeroU32::new(2).expect("nz"),
            ),
            crate::ContextBinding::full_history(),
            crate::ModelBinding::new("m1", Arc::new(DummyModel), EffectRecovery::SafeToReplay),
            vec![
                crate::AgentToolBinding::new(
                    "t1",
                    Arc::new(DummyTool(ToolSpec {
                        name: "read".to_owned(),
                        description: "read".to_owned(),
                        input_schema: json!({"type": "object"}),
                    })),
                    EffectRecovery::SafeToReplay,
                )
                .with_concurrency(concurrency),
            ],
        )
        .expect("runtime")
    };
    let exclusive = build(ToolConcurrency::Exclusive);
    let parallel = build(ToolConcurrency::ParallelSafe);
    assert_ne!(
        exclusive.manifest().config_digest,
        parallel.manifest().config_digest,
        "changing ToolConcurrency must change the frozen manifest config_digest"
    );
}

struct TamperFixture<'a> {
    loop_plugin: &'a AgentLoop,
    agent_id: AgentId,
    session_id: SessionId,
    op_id: OperationId,
    manifest: &'a RuntimeManifest,
    cmd: &'a Command,
}

impl TamperFixture<'_> {
    fn assert_rejected(
        &self,
        label: &str,
        cp: renoa_kernel::Checkpoint,
        binding: &str,
        tampered_req: serde_json::Value,
    ) {
        let decide_err = self
            .loop_plugin
            .decide(LoopInput {
                agent_id: self.agent_id,
                session_id: self.session_id,
                operation_id: self.op_id,
                runtime_manifest: self.manifest.clone(),
                command: self.cmd.clone(),
                events: Vec::new(),
                steers: Vec::new(),
                checkpoint: Some(cp.clone()),
                effect_batch: Some(SettledEffectBatch {
                    batch_id: EffectBatchId::new(),
                    effects: vec![SettledEffect {
                        effect_id: EffectId::new(),
                        binding: binding.to_owned(),
                        binding_revision: "1".to_owned(),
                        request: tampered_req.clone(),
                        outcome: EffectOutcome::Failure {
                            message: "boom".to_owned(),
                        },
                    }],
                }),
            })
            .expect_err("tampered settle must fail");
        assert!(
            decide_err
                .message()
                .contains("differs from durable loop state"),
            "{label} decide error: {}",
            decide_err.message()
        );

        let unknown_batch = EffectBatchFacts {
            batch_id: EffectBatchId::new(),
            effects: vec![EffectFact::OutcomeUnknown(UnsettledEffect {
                effect_id: EffectId::new(),
                binding: binding.to_owned(),
                binding_revision: "1".to_owned(),
                request: tampered_req,
            })],
        };
        let cancel_err = self
            .loop_plugin
            .cancel_operation(CancellationInput {
                agent_id: self.agent_id,
                session_id: self.session_id,
                operation_id: self.op_id,
                command: self.cmd.clone(),
                events: Vec::new(),
                checkpoint: Some(cp.clone()),
                effect_batch: Some(unknown_batch.clone()),
            })
            .expect_err("tampered cancel must fail");
        assert!(
            cancel_err
                .message()
                .contains("differs from durable loop state"),
            "{label} cancel error: {}",
            cancel_err.message()
        );

        let abandon_err = self
            .loop_plugin
            .abandon_unknown_effect(UnknownEffectInput {
                agent_id: self.agent_id,
                session_id: self.session_id,
                operation_id: self.op_id,
                command: self.cmd.clone(),
                events: Vec::new(),
                checkpoint: cp,
                effect_batch: unknown_batch,
            })
            .expect_err("tampered abandon must fail");
        assert!(
            abandon_err
                .message()
                .contains("differs from durable loop state"),
            "{label} abandon error: {}",
            abandon_err.message()
        );
    }
}

fn code_mode_tool_event(call_id: &str, text: &str, is_error: bool) -> NewEvent {
    NewEvent::new(
        MESSAGE_EVENT_KIND,
        serde_json::to_value(Message::Tool {
            result: renoa_agent::ToolResult {
                call_id: call_id.to_owned(),
                name: "code_mode".to_owned(),
                content: vec![ContentBlock::text(text)],
                details: None,
                is_error,
                closing: None,
            },
        })
        .expect("message"),
    )
}

fn code_wave_fixture(
    op_id: OperationId,
    outer_calls: Vec<ToolCall>,
    plugin_calls: Vec<(u32, &str)>,
) -> (renoa_kernel::Checkpoint, Vec<ToolCall>) {
    let mut run = CodeRun::new(op_id, 1, &outer_calls[0]);
    let calls = CodeCallBatch::new(
        plugin_calls
            .into_iter()
            .map(|(call_id, reference)| CodePluginCall {
                call_id,
                reference: reference.to_owned(),
                arguments: json!({}),
            })
            .collect(),
    )
    .expect("wave");
    run.add_wave(calls.len()).expect("budget");
    let requests = calls
        .ordered()
        .map(|call| nested_tool_call(&run, call, "tool_execute"))
        .collect();
    let cp = checkpoint(LoopPhase::AwaitingCodeCalls {
        model_turns: 1,
        pending: PendingToolCalls::new(outer_calls).expect("pending"),
        run,
        snapshot: "snap".to_owned(),
        calls,
    })
    .expect("cp");
    (cp, requests)
}

#[test]
fn abandon_unknown_code_calls_reports_settled_and_unknown_children_and_balances_outer_calls() {
    let op_id = OperationId::new();
    let (cp, reqs) = code_wave_fixture(
        op_id,
        vec![
            named_call("outer", "code_mode"),
            named_call("later", "code_mode"),
        ],
        vec![(9, "mcp:first"), (3, "mcp:second")],
    );
    let abandonment = tamper_loop_plugin()
        .abandon_unknown_effect(UnknownEffectInput {
            agent_id: AgentId::new(),
            session_id: SessionId::new(),
            operation_id: op_id,
            command: text_command("test"),
            events: Vec::new(),
            checkpoint: cp,
            effect_batch: EffectBatchFacts {
                batch_id: EffectBatchId::new(),
                effects: vec![
                    EffectFact::Settled(SettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/tool_execute".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&reqs[0]).expect("first req"),
                        outcome: EffectOutcome::Success(ok_tool_result_value(&reqs[0], "first ok")),
                    }),
                    EffectFact::OutcomeUnknown(UnsettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/tool_execute".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&reqs[1]).expect("second req"),
                    }),
                ],
            },
        })
        .expect("abandonment");
    let expected_outer = serde_json::to_string(&json!({
        "error": "An MCP call may have finished, but Code Mode could not recover its result.",
        "completed_calls": [
            {"wave": 1, "call_id": 9, "tool": "mcp:first", "status": "ok", "summary": "first ok", "may_have_changed_state": true},
            {"wave": 1, "call_id": 3, "tool": "mcp:second", "status": "outcome_unknown", "summary": "outcome unknown: call may or may not have run (not replayed)", "may_have_changed_state": true},
        ],
    }))
    .expect("expected outer");
    assert_eq!(
        abandonment.events,
        vec![
            code_mode_tool_event("outer", &expected_outer, true),
            code_mode_tool_event(
                "later",
                "Tool call was not run because Code Mode did not complete.",
                true,
            ),
        ]
    );
}

#[test]
fn settle_code_calls_partial_adapter_failure_reports_every_child_in_wave() {
    let op_id = OperationId::new();
    let (cp, reqs) = code_wave_fixture(
        op_id,
        vec![named_call("outer", "code_mode")],
        vec![(1, "mcp:broken"), (2, "mcp:succeeded")],
    );
    let decision = tamper_loop_plugin()
        .decide(LoopInput {
            agent_id: AgentId::new(),
            session_id: SessionId::new(),
            operation_id: op_id,
            runtime_manifest: test_manifest("20", 7),
            command: text_command("test"),
            events: Vec::new(),
            steers: Vec::new(),
            checkpoint: Some(cp),
            effect_batch: Some(SettledEffectBatch {
                batch_id: EffectBatchId::new(),
                effects: vec![
                    SettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/tool_execute".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&reqs[0]).expect("req"),
                        outcome: EffectOutcome::Failure {
                            message: "adapter crashed".to_owned(),
                        },
                    },
                    SettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/tool_execute".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&reqs[1]).expect("req"),
                        outcome: EffectOutcome::Success(ok_tool_result_value(&reqs[1], "ran fine")),
                    },
                ],
            }),
        })
        .expect("partial wave failure");
    let LoopDecision::Fail { events, reason, .. } = decision else {
        panic!("expected Fail");
    };
    assert_eq!(reason, "adapter crashed");
    let expected_text = serde_json::to_string(&json!({
        "error": "adapter crashed",
        "completed_calls": [
            {"wave": 1, "call_id": 1, "tool": "mcp:broken", "status": "error", "summary": "adapter crashed", "may_have_changed_state": true},
            {"wave": 1, "call_id": 2, "tool": "mcp:succeeded", "status": "ok", "summary": "ran fine", "may_have_changed_state": true},
        ],
    }))
    .expect("expected text");
    assert_eq!(
        events,
        vec![code_mode_tool_event("outer", &expected_text, true)]
    );
}

#[test]
fn awaiting_code_calls_rejects_missing_calls_log() {
    let op_id = OperationId::new();
    let (cp, _) = code_wave_fixture(
        op_id,
        vec![named_call("outer", "code_mode")],
        vec![(1, "mcp:first")],
    );
    let mut bad_state = cp.state().clone();
    assert!(
        bad_state["run"]
            .as_object_mut()
            .expect("run object")
            .remove("calls_log")
            .is_some()
    );
    let tampered_cp = renoa_kernel::Checkpoint::new(7, bad_state);
    assert!(
        crate::format::decode_checkpoint(&tampered_cp).is_err(),
        "schema-7 CodeRun checkpoint missing calls_log must fail closed"
    );
}

#[test]
fn awaiting_code_calls_rejects_in_flight_calls_log_entries() {
    let op_id = OperationId::new();
    let (cp, _) = code_wave_fixture(
        op_id,
        vec![named_call("outer", "code_mode")],
        vec![(1, "mcp:first")],
    );
    let mut bad_state = cp.state().clone();
    bad_state["run"]["calls_log"] = json!([{
        "wave": 1,
        "call_id": 1,
        "reference": "mcp:first",
        "status": "ok",
        "summary": "already logged",
        "may_have_changed_state": true,
    }]);
    let tampered_cp = renoa_kernel::Checkpoint::new(7, bad_state);
    assert!(
        crate::format::decode_checkpoint(&tampered_cp).is_err(),
        "AwaitingCodeCalls with in-flight wave in calls_log must fail closed"
    );
}

#[test]
fn closing_overflow_with_unknown_sibling_keeps_completed_calls() {
    let op_id = OperationId::new();
    let outer = named_call("outer", "code_mode");
    let (cp, reqs) = code_wave_fixture(
        op_id,
        vec![outer.clone()],
        vec![
            (1, "owner:ask_owner"),
            (2, "mcp:large_read"),
            (3, "mcp:mutating"),
        ],
    );
    let assistant_event = renoa_kernel::SemanticEvent {
        event_id: renoa_kernel::EventId::new(),
        operation_id: op_id,
        command_id: CommandId::new(),
        sequence: 0,
        kind: MESSAGE_EVENT_KIND.to_owned(),
        payload: serde_json::to_value(Message::Assistant {
            content: vec![renoa_agent::AssistantContent::tool_call(outer)],
            stop_reason: renoa_agent::StopReason::ToolUse,
            usage: None,
            metadata: renoa_agent::AssistantMetadata::default(),
        })
        .expect("assistant"),
    };
    let closing_result = serde_json::to_value(renoa_agent::ToolResult {
        call_id: reqs[0].id.clone(),
        name: reqs[0].name.clone(),
        content: vec![ContentBlock::text("asked")],
        details: None,
        is_error: false,
        closing: Some(renoa_agent::Closing {
            message: "Confirm?".to_owned(),
            not_run: "skipped".to_owned(),
        }),
    })
    .expect("closing");
    let large_text = "x".repeat(1_200_000);
    let decision = tamper_loop_plugin()
        .resolve_unknown_effect(UnknownEffectInput {
            agent_id: AgentId::new(),
            session_id: SessionId::new(),
            operation_id: op_id,
            command: text_command("test"),
            events: vec![assistant_event],
            checkpoint: cp,
            effect_batch: EffectBatchFacts {
                batch_id: EffectBatchId::new(),
                effects: vec![
                    EffectFact::Settled(SettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/tool_execute".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&reqs[0]).expect("ask req"),
                        outcome: EffectOutcome::Success(closing_result),
                    }),
                    EffectFact::Settled(SettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/tool_execute".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&reqs[1]).expect("read req"),
                        outcome: EffectOutcome::Success(ok_tool_result_value(
                            &reqs[1],
                            &large_text,
                        )),
                    }),
                    EffectFact::OutcomeUnknown(UnsettledEffect {
                        effect_id: EffectId::new(),
                        binding: "renoa.agent.tool/tool_execute".to_owned(),
                        binding_revision: "1".to_owned(),
                        request: serde_json::to_value(&reqs[2]).expect("mut req"),
                    }),
                ],
            },
        })
        .expect("resolve unknown with closing overflow")
        .expect("must return WaitForInput");
    let LoopDecision::WaitForInput { events, .. } = decision else {
        panic!("expected WaitForInput");
    };
    let expected_stop_text = serde_json::to_string(&json!({
        "stopped": "a call ended the turn",
        "completed_calls": [
            {"wave": 1, "call_id": 1, "tool": "owner:ask_owner", "status": "ok", "summary": "asked", "may_have_changed_state": true},
            {"wave": 1, "call_id": 2, "tool": "mcp:large_read", "status": "ok", "summary": format!("{}…", "x".repeat(159)), "may_have_changed_state": true},
            {"wave": 1, "call_id": 3, "tool": "mcp:mutating", "status": "outcome_unknown", "summary": "outcome unknown: call may or may not have run (not replayed)", "may_have_changed_state": true},
        ],
    }))
    .expect("expected stop text");
    assert_eq!(
        events[0],
        code_mode_tool_event("outer", &expected_stop_text, false)
    );
}
