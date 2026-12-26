use std::{
    ops::ControlFlow,
    sync::{Arc, Mutex},
};

use serde_json::json;
use tempfile::tempdir;

use crate::{
    AgentId, Checkpoint, Command, CommandId, DriveResult, EffectAdapter, EffectBinding,
    EffectCompletion, EffectFuture, EffectInvocation, EffectOutcome, EffectRecovery, EffectRequest,
    EventScope, Kernel, KernelError, LoopBinding, LoopDecision, LoopError, LoopInput, LoopPlugin,
    NewEvent, OperationOutcome, Runtime, SessionId,
};

struct RecordingScopedLoop {
    scope: EventScope,
    seen_sequences: Arc<Mutex<Vec<Vec<u64>>>>,
    with_effect: bool,
}

impl LoopPlugin for RecordingScopedLoop {
    fn event_scope(&self, _checkpoint: Option<&Checkpoint>) -> EventScope {
        self.scope
    }

    fn decide(&self, input: LoopInput) -> Result<LoopDecision, LoopError> {
        self.seen_sequences
            .lock()
            .expect("seen lock")
            .push(input.events.iter().map(|event| event.sequence).collect());
        if self.with_effect && input.checkpoint.is_none() {
            return Ok(LoopDecision::AppendEventsAndContinue {
                checkpoint: Checkpoint::new(1, json!({ "step": "emit" })),
                events: vec![NewEvent::new("msg", json!({ "n": 1 }))],
            });
        }
        if self.with_effect
            && input
                .checkpoint
                .as_ref()
                .is_some_and(|cp| cp.state()["step"] == "emit")
        {
            return Ok(LoopDecision::InvokeEffects {
                checkpoint: Checkpoint::new(1, json!({ "step": "effect" })),
                effects: vec![EffectRequest {
                    binding: "echo".to_owned(),
                    request: json!({ "ping": true }),
                    recovery: EffectRecovery::SafeToReplay,
                }],
            });
        }
        let mut events = vec![NewEvent::new("msg", json!({ "done": true }))];
        if let Some(cp_boundary) = input.command.content().get("checkpoint_through") {
            events.push(NewEvent::new(
                "test.checkpoint.v1",
                json!({ "covered_through": cp_boundary }),
            ));
        }
        Ok(LoopDecision::Complete {
            checkpoint: Checkpoint::new(1, json!({ "step": "done" })),
            events,
        })
    }
}

struct EchoAdapter;

impl EffectAdapter for EchoAdapter {
    fn invoke(&self, _invocation: EffectInvocation) -> EffectFuture<'_> {
        Box::pin(async { EffectCompletion::Settled(EffectOutcome::Success(json!({ "ok": true }))) })
    }
}

fn runtime_with_scope(
    scope: EventScope,
    seen: Arc<Mutex<Vec<Vec<u64>>>>,
    with_effect: bool,
) -> Runtime {
    Runtime::new(
        LoopBinding::new(
            "scoped-loop",
            "1",
            Arc::new(RecordingScopedLoop {
                scope,
                seen_sequences: seen,
                with_effect,
            }),
        ),
        1,
        "scoped-config-1",
        vec![EffectBinding::new("echo", "1", Arc::new(EchoAdapter))],
    )
    .expect("valid runtime")
}

#[test]
fn session_agent_avoids_hydrating_operations_and_rejects_missing_session() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("kernel.sqlite3");
    let kernel = Kernel::open(&db).expect("open kernel");
    let agent_id = AgentId::new();
    let session_id = SessionId::new();
    kernel.create_agent(agent_id).expect("create agent");
    kernel
        .create_session(session_id, agent_id)
        .expect("create session");
    kernel
        .submit(session_id, Command::new(CommandId::new(), json!("hello")))
        .expect("submit");

    // Corrupt commands.content_json so `inspect` fails, proving `session_agent`
    // only reads `sessions.agent_id`.
    kernel
        .database
        .with_connection(|conn| {
            conn.execute("UPDATE commands SET content_json = '{not-json'", [])
                .map_err(crate::schema::sqlite_error)
        })
        .expect("corrupt command json");

    assert!(matches!(
        kernel.inspect(session_id),
        Err(KernelError::Corrupt(_))
    ));
    assert_eq!(
        kernel.session_agent(session_id).expect("session_agent"),
        agent_id
    );
    assert!(matches!(
        kernel.session_agent(SessionId::new()),
        Err(KernelError::SessionNotFound(_))
    ));
}

#[test]
fn visit_session_commands_rev_stops_early_without_decoding_older_rows() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("kernel.sqlite3");
    let kernel = Kernel::open(&db).expect("open kernel");
    let agent_id = AgentId::new();
    let session_id = SessionId::new();
    kernel.create_agent(agent_id).expect("agent");
    kernel
        .create_session(session_id, agent_id)
        .expect("session");

    let oldest = CommandId::new();
    let newest = CommandId::new();
    kernel
        .submit(session_id, Command::new(oldest, json!("oldest")))
        .expect("submit oldest");
    kernel
        .submit(session_id, Command::new(newest, json!("newest")))
        .expect("submit newest");

    kernel
        .database
        .with_connection(|conn| {
            conn.execute(
                "UPDATE commands SET content_json = '{corrupt' WHERE command_id = ?1",
                [oldest.to_string()],
            )
            .map_err(crate::schema::sqlite_error)
        })
        .expect("corrupt oldest command");

    // Eager `session_commands_rev` fails on the older corrupt row, while lazy
    // `visit_session_commands_rev` stops at the newest row cleanly.
    assert!(matches!(
        kernel.session_commands_rev(session_id),
        Err(KernelError::Corrupt(_))
    ));
    let seen = kernel
        .visit_session_commands_rev(session_id, |_, command| {
            ControlFlow::Break(command.command_id())
        })
        .expect("visit newest");
    assert_eq!(seen, Some(newest));
}

#[tokio::test]
async fn operation_and_command_events_and_visit_rev_scope_and_detect_gaps() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("kernel.sqlite3");
    let kernel = Kernel::open(&db).expect("open kernel");
    let agent_id = AgentId::new();
    let session_id = SessionId::new();
    kernel.create_agent(agent_id).expect("agent");
    kernel
        .create_session(session_id, agent_id)
        .expect("session");

    let seen = Arc::new(Mutex::new(Vec::new()));
    let runtime = runtime_with_scope(EventScope::FullSession, Arc::clone(&seen), false);

    let cmd1 = CommandId::new();
    let op1 = kernel
        .submit(session_id, Command::new(cmd1, json!({})))
        .expect("submit 1")
        .operation_id;
    kernel.drive(session_id, &runtime).await.expect("drive 1");

    let cmd2 = CommandId::new();
    let op2 = kernel
        .submit(session_id, Command::new(cmd2, json!({})))
        .expect("submit 2")
        .operation_id;
    kernel.drive(session_id, &runtime).await.expect("drive 2");

    // Corrupt op1's payload_json: scoped op2/cmd2 and reverse early-stop reads
    // must succeed without decoding op1.
    kernel
        .database
        .with_connection(|conn| {
            conn.execute(
                "UPDATE semantic_events SET payload_json = '{corrupt' WHERE operation_id = ?1",
                [op1.to_string()],
            )
            .map_err(crate::schema::sqlite_error)
        })
        .expect("corrupt op1 payload");

    let op2_events = kernel
        .operation_events(session_id, op2)
        .expect("operation_events op2");
    assert_eq!(op2_events.len(), 1);
    assert_eq!(op2_events[0].operation_id, op2);

    let cmd2_events = kernel
        .command_events(session_id, cmd2)
        .expect("command_events cmd2");
    assert_eq!(cmd2_events, op2_events);
    assert!(
        kernel
            .command_events(session_id, CommandId::new())
            .expect("unknown command events")
            .is_empty()
    );

    let newest_seq = kernel
        .visit_events_rev(session_id, &["msg"], |event| {
            ControlFlow::Break(event.sequence)
        })
        .expect("visit_events_rev");
    assert_eq!(newest_seq, Some(1));

    // Delete sequence 0 to create a journal gap: all scoped readers MUST fail closed.
    kernel
        .database
        .with_connection(|conn| {
            conn.execute("DELETE FROM semantic_events WHERE sequence = 0", [])
                .map_err(crate::schema::sqlite_error)
        })
        .expect("delete seq 0");

    assert!(matches!(
        kernel.operation_events(session_id, op2),
        Err(KernelError::Corrupt(_))
    ));
    assert!(matches!(
        kernel.command_events(session_id, cmd2),
        Err(KernelError::Corrupt(_))
    ));
    assert!(matches!(
        kernel.visit_events_rev(session_id, &["msg"], |e| ControlFlow::Break(e.sequence)),
        Err(KernelError::Corrupt(_))
    ));
}

#[tokio::test]
async fn event_scope_active_operation_and_from_checkpoint_skip_superseded_history() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("kernel.sqlite3");
    let kernel = Kernel::open(&db).expect("open kernel");
    let agent_id = AgentId::new();
    let session_id = SessionId::new();
    kernel.create_agent(agent_id).expect("agent");
    kernel
        .create_session(session_id, agent_id)
        .expect("session");

    let full_runtime = runtime_with_scope(
        EventScope::FullSession,
        Arc::new(Mutex::new(Vec::new())),
        false,
    );
    let op0 = kernel
        .submit(session_id, Command::new(CommandId::new(), json!({})))
        .expect("submit 0")
        .operation_id;
    kernel
        .drive(session_id, &full_runtime)
        .await
        .expect("drive 0");
    kernel
        .submit(
            session_id,
            Command::new(CommandId::new(), json!({ "checkpoint_through": 1 })),
        )
        .expect("submit 1");
    kernel
        .drive(session_id, &full_runtime)
        .await
        .expect("drive 1");

    // Corrupt op0's payload_json (superseded before checkpoint boundary op1).
    kernel
        .database
        .with_connection(|conn| {
            conn.execute(
                "UPDATE semantic_events SET payload_json = '{corrupt' WHERE operation_id = ?1",
                [op0.to_string()],
            )
            .map_err(crate::schema::sqlite_error)
        })
        .expect("corrupt op0");

    let cp_seen = Arc::new(Mutex::new(Vec::new()));
    let cp_runtime = runtime_with_scope(
        EventScope::FromCheckpoint {
            checkpoint_kind: "test.checkpoint.v1",
            boundary_field: "covered_through",
        },
        Arc::clone(&cp_seen),
        true,
    );
    kernel
        .submit(session_id, Command::new(CommandId::new(), json!({})))
        .expect("submit 2");
    assert!(matches!(
        kernel
            .drive(session_id, &cp_runtime)
            .await
            .expect("drive 2"),
        DriveResult::Finished {
            outcome: OperationOutcome::Completed,
            ..
        }
    ));
    let recorded = cp_seen.lock().expect("cp seen").clone();
    assert_eq!(recorded[0], vec![1, 2]);
    assert_eq!(recorded[1], vec![1, 2, 3]);
    assert_eq!(recorded[2], vec![1, 2, 3]);

    let active_seen = Arc::new(Mutex::new(Vec::new()));
    let active_runtime =
        runtime_with_scope(EventScope::ActiveOperation, Arc::clone(&active_seen), true);
    kernel
        .submit(session_id, Command::new(CommandId::new(), json!({})))
        .expect("submit 3");
    kernel
        .drive(session_id, &active_runtime)
        .await
        .expect("drive 3");
    let active_recorded = active_seen.lock().expect("active seen").clone();
    assert_eq!(active_recorded[0], Vec::<u64>::new());
    assert_eq!(active_recorded[1], vec![5]);
    assert_eq!(active_recorded[2], vec![5]);
}

#[tokio::test]
async fn event_scope_from_checkpoint_falls_back_on_stale_checkpoint_and_rejects_gaps() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("kernel.sqlite3");
    let kernel = Kernel::open(&db).expect("open kernel");
    let agent_id = AgentId::new();
    let session_id = SessionId::new();
    kernel.create_agent(agent_id).expect("agent");
    kernel
        .create_session(session_id, agent_id)
        .expect("session");

    let full_runtime = runtime_with_scope(
        EventScope::FullSession,
        Arc::new(Mutex::new(Vec::new())),
        false,
    );
    kernel
        .submit(session_id, Command::new(CommandId::new(), json!({})))
        .expect("submit 0");
    kernel
        .drive(session_id, &full_runtime)
        .await
        .expect("drive 0");
    kernel
        .submit(
            session_id,
            Command::new(CommandId::new(), json!({ "checkpoint_through": 1 })),
        )
        .expect("submit 1");
    kernel
        .drive(session_id, &full_runtime)
        .await
        .expect("drive 1");
    kernel
        .submit(
            session_id,
            Command::new(CommandId::new(), json!({ "checkpoint_through": 1 })),
        )
        .expect("submit stale cp");
    kernel
        .drive(session_id, &full_runtime)
        .await
        .expect("drive stale cp");

    let fallback_seen = Arc::new(Mutex::new(Vec::new()));
    let fallback_runtime = runtime_with_scope(
        EventScope::FromCheckpoint {
            checkpoint_kind: "test.checkpoint.v1",
            boundary_field: "covered_through",
        },
        Arc::clone(&fallback_seen),
        false,
    );
    kernel
        .submit(session_id, Command::new(CommandId::new(), json!({})))
        .expect("submit after stale cp");
    kernel
        .drive(session_id, &fallback_runtime)
        .await
        .expect("drive fallback");
    assert_eq!(
        fallback_seen.lock().expect("fallback seen")[0].first(),
        Some(&0),
        "non-advancing checkpoint must fall back to sequence 0"
    );

    // Delete sequence 0: even ActiveOperation MUST fail closed on gap before running loop.
    kernel
        .database
        .with_connection(|conn| {
            conn.execute("DELETE FROM semantic_events WHERE sequence = 0", [])
                .map_err(crate::schema::sqlite_error)
        })
        .expect("delete seq 0");
    let active_runtime = runtime_with_scope(
        EventScope::ActiveOperation,
        Arc::new(Mutex::new(Vec::new())),
        false,
    );
    kernel
        .submit(session_id, Command::new(CommandId::new(), json!({})))
        .expect("submit after gap");
    assert!(matches!(
        kernel.drive(session_id, &active_runtime).await,
        Err(KernelError::Corrupt(_))
    ));
}

#[tokio::test]
async fn abandon_unknown_effect_checks_runtime_manifest_before_calling_event_scope() {
    struct UnknownAdapter;
    impl EffectAdapter for UnknownAdapter {
        fn invoke(&self, _invocation: EffectInvocation) -> EffectFuture<'_> {
            Box::pin(async { EffectCompletion::OutcomeUnknown })
        }
    }

    struct PanickingScopeLoop;
    impl LoopPlugin for PanickingScopeLoop {
        fn event_scope(&self, _checkpoint: Option<&Checkpoint>) -> EventScope {
            panic!("mismatched runtime must never receive persisted checkpoint via event_scope");
        }

        fn decide(&self, _input: LoopInput) -> Result<LoopDecision, LoopError> {
            unreachable!("mismatched runtime must not decide");
        }
    }

    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("kernel.sqlite3");
    let kernel = Kernel::open(&db).expect("open kernel");
    let agent_id = AgentId::new();
    let session_id = SessionId::new();
    kernel.create_agent(agent_id).expect("agent");
    kernel
        .create_session(session_id, agent_id)
        .expect("session");

    let runtime_a = Runtime::new(
        LoopBinding::new(
            "scoped-loop",
            "1",
            Arc::new(RecordingScopedLoop {
                scope: EventScope::ActiveOperation,
                seen_sequences: Arc::new(Mutex::new(Vec::new())),
                with_effect: true,
            }),
        ),
        1,
        "config-a",
        vec![EffectBinding::new("echo", "1", Arc::new(UnknownAdapter))],
    )
    .expect("runtime a");
    let runtime_b = Runtime::new(
        LoopBinding::new("other-loop", "1", Arc::new(PanickingScopeLoop)),
        1,
        "config-b",
        vec![EffectBinding::new("echo", "1", Arc::new(UnknownAdapter))],
    )
    .expect("runtime b");

    let op_id = kernel
        .submit(session_id, Command::new(CommandId::new(), json!({})))
        .expect("submit")
        .operation_id;
    assert_eq!(
        kernel.drive(session_id, &runtime_a).await.expect("drive"),
        DriveResult::Blocked {
            operation_id: op_id
        }
    );
    assert!(matches!(
        kernel.abandon_unknown_effect(session_id, op_id, &runtime_b),
        Err(KernelError::RuntimeMismatch)
    ));
}
