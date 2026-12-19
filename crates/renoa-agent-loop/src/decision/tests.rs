use std::{collections::BTreeMap, num::NonZeroU32, sync::Arc};

use renoa_agent::{ContentBlock, Message, ModelRequest, ToolCall, ToolSpec};
use renoa_kernel::{
    AgentId, CancellationInput, Command, CommandId, EffectBatchFacts, EffectBatchId, EffectFact,
    EffectId, EffectOutcome, EffectRecovery, LoopDecision, LoopInput, LoopPlugin, NewEvent,
    OperationId, RuntimeManifest, SessionId, SettledEffect, SettledEffectBatch, UnknownEffectInput,
    UnsettledEffect,
};
use serde_json::json;

use super::{AgentLoop, COMPACTION_EFFECT_BINDING, LoopCodeMode, LoopTool};
use crate::{
    AgentCommand, AgentLoopConfig, FullHistoryStrategy, MESSAGE_EVENT_KIND,
    code_mode::{
        CODE_STEP_EFFECT_BINDING, CodeRun, CodeStep, CodeStepRequest, spec as code_mode_spec,
    },
    format::{CompactionUsage, LoopPhase, checkpoint, digest_json_value},
    pending_tools::PendingToolCalls,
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
            checkpoint_schema_version: 5,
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
                pending: PendingToolCalls::new(vec![first.clone(), second.clone()])
                    .expect("pending calls"),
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
    let agent_id = AgentId::new();
    let session_id = SessionId::new();
    let cmd = Command::new(
        CommandId::new(),
        serde_json::to_value(AgentCommand::text("test")).expect("command"),
    );
    let manifest = RuntimeManifest {
        loop_binding: "test".to_owned(),
        loop_revision: "18".to_owned(),
        checkpoint_schema_version: 5,
        effect_bindings: BTreeMap::new(),
        config_digest: "test".to_owned(),
    };
    let loop_plugin = tamper_loop_plugin();

    // 1. AwaitingCodeStep tampered request
    let code_call = ToolCall {
        id: "cm-call".to_owned(),
        name: "code_mode".to_owned(),
        arguments: json!({ "source": "return 1" }),
        thought_signature: None,
        namespace: None,
    };
    let run = CodeRun::new(op_id, 1, &code_call);
    let original_step = serde_json::to_value(CodeStepRequest {
        run_id: run.run_id.clone(),
        step: CodeStep::Start {
            source: "return 1".to_owned(),
        },
    })
    .expect("encode original step");
    let tampered_step = serde_json::to_value(CodeStepRequest {
        run_id: run.run_id.clone(),
        step: CodeStep::Start {
            source: "return 2".to_owned(),
        },
    })
    .expect("encode tampered step");
    let code_cp = checkpoint(LoopPhase::AwaitingCodeStep {
        model_turns: 1,
        pending: PendingToolCalls::new(vec![code_call]).expect("pending"),
        run,
        request_digest: digest_json_value(&original_step),
    })
    .expect("code checkpoint");

    // 2. AwaitingCompaction tampered request
    let original_compaction = serde_json::to_value(ModelRequest {
        system_prompt: "summarize".to_owned(),
        messages: vec![Message::user_text("original")],
        tools: Vec::new(),
    })
    .expect("encode original compaction");
    let tampered_compaction = serde_json::to_value(ModelRequest {
        system_prompt: "summarize".to_owned(),
        messages: vec![Message::user_text("tampered")],
        tools: Vec::new(),
    })
    .expect("encode tampered compaction");
    let compaction_cp = checkpoint(LoopPhase::AwaitingCompaction {
        model_turns: 1,
        covered_through_sequence: 0,
        request_digest: digest_json_value(&original_compaction),
        max_attempts: NonZeroU32::new(2).expect("nonzero"),
        attempt: NonZeroU32::MIN,
        prior_usage: CompactionUsage::None,
    })
    .expect("compaction checkpoint");

    let fixture = TamperFixture {
        loop_plugin: &loop_plugin,
        agent_id,
        session_id,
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
    ] {
        fixture.assert_rejected(label, cp, binding, tampered_req);
    }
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
