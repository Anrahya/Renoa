use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use renoa_kernel::{
    AgentId, Checkpoint, Command, CommandId, DriveResult, EffectAdapter, EffectBinding,
    EffectCompletion, EffectFact, EffectFuture, EffectInvocation, EffectOutcome, EffectRecovery,
    EffectRequest, EffectStatus, EventCursor, Kernel, KernelError, LoopBinding, LoopDecision,
    LoopError, LoopInput, LoopPlugin, NewEvent, OperationOutcome, OperationStatus, Runtime,
    SessionId, UnknownEffectAbandonment, UnknownEffectInput,
};
use tempfile::tempdir;

const ABANDONED_REASON: &str = "effect outcome is unknown; operation was abandoned";

/// The sentence a build before this change persisted for the same abandonment.
const LEGACY_ABANDONED_REASON: &str =
    "effect outcome is unknown; operation was abandoned without replay";

#[tokio::test]
async fn abandonment_is_atomic_idempotent_and_unblocks_queued_work() {
    let directory = tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let session_id = create_session(&kernel);
    let blocked = kernel
        .submit(
            session_id,
            Command::new(CommandId::new(), serde_json::json!({"effect": true})),
        )
        .expect("submit effect command");
    let queued = kernel
        .submit(
            session_id,
            Command::new(CommandId::new(), serde_json::json!({"effect": false})),
        )
        .expect("submit queued command");
    let abandon_calls = Arc::new(AtomicUsize::new(0));
    let adapter_calls = Arc::new(AtomicUsize::new(0));
    let main_runtime = runtime(
        "config-v1",
        Arc::clone(&abandon_calls),
        Arc::clone(&adapter_calls),
    );

    assert_eq!(
        kernel
            .drive(session_id, &main_runtime)
            .await
            .expect("drive unknown effect"),
        DriveResult::Blocked {
            operation_id: blocked.operation_id,
        }
    );

    assert_rejected_attempts(
        &kernel,
        session_id,
        blocked.operation_id,
        &main_runtime,
        &abandon_calls,
        &adapter_calls,
    );

    let expected = OperationOutcome::Failed {
        reason: ABANDONED_REASON.to_owned(),
    };
    assert_eq!(
        kernel
            .abandon_unknown_effect(session_id, blocked.operation_id, &main_runtime)
            .expect("abandon unknown effect"),
        expected
    );
    assert_eq!(
        kernel
            .abandon_unknown_effect(session_id, blocked.operation_id, &main_runtime)
            .expect("retry abandonment after lost reply"),
        expected
    );
    assert_eq!(abandon_calls.load(Ordering::SeqCst), 1);
    assert_eq!(adapter_calls.load(Ordering::SeqCst), 1);

    let snapshot = kernel.inspect(session_id).expect("inspect abandonment");
    assert_eq!(snapshot.operations[0].status, OperationStatus::Failed);
    assert_eq!(snapshot.operations[0].outcome, Some(expected));
    assert_eq!(
        snapshot.operations[0].effect_batches[0].effects[0].status,
        EffectStatus::OutcomeUnknown
    );
    assert_eq!(
        snapshot.operations[0].effect_batches[0].effects[0].outcome,
        None
    );
    let events = kernel
        .events_after(session_id, EventCursor::START)
        .expect("read abandonment events")
        .events;
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, "started");
    assert_eq!(events[1].kind, "unknown_effect_abandoned");

    assert!(matches!(
        kernel
            .drive(session_id, &main_runtime)
            .await
            .expect("drive queued work"),
        DriveResult::Finished {
            operation_id,
            outcome: OperationOutcome::Completed,
        } if operation_id == queued.operation_id
    ));
    assert_eq!(adapter_calls.load(Ordering::SeqCst), 1);
    assert!(matches!(
        kernel.abandon_unknown_effect(session_id, queued.operation_id, &main_runtime),
        Err(KernelError::NoUnknownEffect(operation_id)) if operation_id == queued.operation_id
    ));
}

#[tokio::test]
async fn corrupted_history_prevents_abandonment_before_the_loop_runs() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let kernel = Kernel::open(&database).expect("open kernel");
    let session_id = create_session(&kernel);
    let blocked = kernel
        .submit(
            session_id,
            Command::new(CommandId::new(), serde_json::json!({"effect": true})),
        )
        .expect("submit command");
    let abandon_calls = Arc::new(AtomicUsize::new(0));
    let runtime = runtime(
        "config-v1",
        Arc::clone(&abandon_calls),
        Arc::new(AtomicUsize::new(0)),
    );
    assert!(matches!(
        kernel.drive(session_id, &runtime).await,
        Ok(DriveResult::Blocked { .. })
    ));
    drop(kernel);

    let connection = rusqlite::Connection::open(&database).expect("open raw database");
    connection
        .execute(
            "DELETE FROM semantic_events WHERE session_id = ?1 AND sequence = 0",
            [session_id.to_string()],
        )
        .expect("remove event without moving high-water mark");
    drop(connection);

    let kernel = Kernel::open(&database).expect("reopen kernel");
    assert!(matches!(
        kernel.abandon_unknown_effect(session_id, blocked.operation_id, &runtime),
        Err(KernelError::Corrupt(_))
    ));
    assert_eq!(abandon_calls.load(Ordering::SeqCst), 0);
    let snapshot = kernel
        .inspect(session_id)
        .expect("inspect blocked operation");
    assert_eq!(
        snapshot.operations[0].status,
        OperationStatus::OutcomeUnknown
    );
    assert_eq!(snapshot.operations[0].outcome, None);
}

#[tokio::test]
async fn abandonment_retry_returns_the_outcome_an_earlier_build_persisted() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let legacy = OperationOutcome::Failed {
        reason: LEGACY_ABANDONED_REASON.to_owned(),
    };
    let (session_id, operation_id, runtime, abandon_calls) =
        abandoned_with_persisted_outcome(&database, &legacy).await;

    let kernel = Kernel::open(&database).expect("reopen kernel");
    assert_eq!(
        kernel
            .abandon_unknown_effect(session_id, operation_id, &runtime)
            .expect("retry the abandonment an earlier build committed"),
        legacy,
        "the retry must return the stored outcome unchanged"
    );
    assert_eq!(
        abandon_calls.load(Ordering::SeqCst),
        1,
        "a committed abandonment must not run the loop again"
    );
    assert_eq!(
        kernel
            .events_after(session_id, EventCursor::START)
            .expect("read abandonment events")
            .events
            .len(),
        2,
        "the retry must not append duplicate events"
    );
}

#[tokio::test]
async fn abandonment_retry_rejects_a_persisted_outcome_that_is_not_a_failure() {
    for outcome in [
        OperationOutcome::Completed,
        OperationOutcome::Cancelled,
        OperationOutcome::WaitingForInput,
    ] {
        let directory = tempdir().expect("temporary directory");
        let database = directory.path().join("kernel.sqlite3");
        let (session_id, operation_id, runtime, _) =
            abandoned_with_persisted_outcome(&database, &outcome).await;

        let kernel = Kernel::open(&database).expect("reopen kernel");
        assert!(
            matches!(
                kernel.abandon_unknown_effect(session_id, operation_id, &runtime),
                Err(KernelError::Corrupt(_))
            ),
            "a definite {outcome:?} outcome must not be readable as an abandonment"
        );
        let snapshot = kernel
            .inspect(session_id)
            .expect("inspect rejected abandonment");
        assert_eq!(snapshot.operations[0].status, OperationStatus::Failed);
        assert_eq!(
            kernel
                .events_after(session_id, EventCursor::START)
                .expect("read events after a rejected abandonment")
                .events
                .len(),
            2,
            "a rejected abandonment must not change durable state"
        );
    }
}

/// Abandons one durable unknown effect and then replaces the persisted terminal
/// outcome, so a test can present a row this build did not write.
async fn abandoned_with_persisted_outcome(
    database: &std::path::Path,
    outcome: &OperationOutcome,
) -> (
    SessionId,
    renoa_kernel::OperationId,
    Runtime,
    Arc<AtomicUsize>,
) {
    let kernel = Kernel::open(database).expect("open kernel");
    let session_id = create_session(&kernel);
    let blocked = kernel
        .submit(
            session_id,
            Command::new(CommandId::new(), serde_json::json!({"effect": true})),
        )
        .expect("submit command");
    let abandon_calls = Arc::new(AtomicUsize::new(0));
    let runtime = runtime(
        "config-v1",
        Arc::clone(&abandon_calls),
        Arc::new(AtomicUsize::new(0)),
    );
    assert!(matches!(
        kernel.drive(session_id, &runtime).await,
        Ok(DriveResult::Blocked { .. })
    ));
    kernel
        .abandon_unknown_effect(session_id, blocked.operation_id, &runtime)
        .expect("abandon unknown effect");
    drop(kernel);

    let connection = rusqlite::Connection::open(database).expect("open raw database");
    connection
        .execute(
            "UPDATE operations SET outcome_json = ?2 WHERE operation_id = ?1",
            rusqlite::params![
                blocked.operation_id.to_string(),
                serde_json::to_string(outcome).expect("encode persisted outcome"),
            ],
        )
        .expect("seed the persisted outcome");
    drop(connection);
    (session_id, blocked.operation_id, runtime, abandon_calls)
}

fn create_session(kernel: &Kernel) -> SessionId {
    let agent_id = AgentId::new();
    let session_id = SessionId::new();
    kernel.create_agent(agent_id).expect("create agent");
    kernel
        .create_session(session_id, agent_id)
        .expect("create session");
    session_id
}

fn assert_rejected_attempts(
    kernel: &Kernel,
    session_id: SessionId,
    operation_id: renoa_kernel::OperationId,
    main_runtime: &Runtime,
    abandon_calls: &Arc<AtomicUsize>,
    adapter_calls: &Arc<AtomicUsize>,
) {
    let incompatible = runtime(
        "different-config",
        Arc::clone(abandon_calls),
        Arc::clone(adapter_calls),
    );
    assert!(matches!(
        kernel.abandon_unknown_effect(session_id, operation_id, &incompatible),
        Err(KernelError::RuntimeMismatch)
    ));
    assert_eq!(abandon_calls.load(Ordering::SeqCst), 0);

    let unsupported = unsupported_runtime(Arc::clone(adapter_calls));
    assert!(matches!(
        kernel.abandon_unknown_effect(session_id, operation_id, &unsupported),
        Err(KernelError::Loop(error))
            if error.message() == "loop plugin does not support unknown-effect abandonment"
    ));
    assert_eq!(
        kernel
            .inspect(session_id)
            .expect("inspect failed abandonment")
            .operations[0]
            .status,
        OperationStatus::OutcomeUnknown
    );
    assert_eq!(abandon_calls.load(Ordering::SeqCst), 0);

    let other_session = create_session(kernel);
    assert!(matches!(
        kernel.abandon_unknown_effect(other_session, operation_id, main_runtime),
        Err(KernelError::NoUnknownEffect(found)) if found == operation_id
    ));
}

fn runtime(
    config_digest: &str,
    abandon_calls: Arc<AtomicUsize>,
    adapter_calls: Arc<AtomicUsize>,
) -> Runtime {
    Runtime::new(
        LoopBinding::new(
            "unknown-effect-loop",
            "1",
            Arc::new(TestLoop {
                abandon_calls,
                observed_unknown: Mutex::new(None),
            }),
        ),
        1,
        config_digest,
        vec![EffectBinding::new(
            "external",
            "1",
            Arc::new(UnknownAdapter(adapter_calls)),
        )],
    )
    .expect("valid runtime")
}

fn unsupported_runtime(adapter_calls: Arc<AtomicUsize>) -> Runtime {
    Runtime::new(
        LoopBinding::new("unknown-effect-loop", "1", Arc::new(UnsupportedLoop)),
        1,
        "config-v1",
        vec![EffectBinding::new(
            "external",
            "1",
            Arc::new(UnknownAdapter(adapter_calls)),
        )],
    )
    .expect("valid unsupported runtime")
}

struct UnsupportedLoop;

impl LoopPlugin for UnsupportedLoop {
    fn decide(&self, _input: LoopInput) -> Result<LoopDecision, LoopError> {
        panic!("ordinary loop decision must not run during abandonment")
    }
}

struct TestLoop {
    abandon_calls: Arc<AtomicUsize>,
    observed_unknown: Mutex<Option<renoa_kernel::EffectId>>,
}

impl LoopPlugin for TestLoop {
    fn decide(&self, input: LoopInput) -> Result<LoopDecision, LoopError> {
        if input.command.content()["effect"] == serde_json::json!(false) {
            return Ok(LoopDecision::Complete {
                checkpoint: Checkpoint::new(1, serde_json::json!({"phase": "done"})),
                events: Vec::new(),
            });
        }
        if input.checkpoint.is_none() {
            return Ok(LoopDecision::AppendEventsAndContinue {
                checkpoint: Checkpoint::new(1, serde_json::json!({"phase": "request"})),
                events: vec![NewEvent::new("started", serde_json::json!(true))],
            });
        }
        Ok(LoopDecision::InvokeEffects {
            checkpoint: Checkpoint::new(1, serde_json::json!({"phase": "awaiting"})),
            effects: vec![EffectRequest {
                binding: "external".to_owned(),
                request: input.command.content().clone(),
                recovery: EffectRecovery::NeverReplay,
            }],
        })
    }

    fn abandon_unknown_effect(
        &self,
        input: UnknownEffectInput,
    ) -> Result<UnknownEffectAbandonment, LoopError> {
        self.abandon_calls.fetch_add(1, Ordering::SeqCst);
        let [EffectFact::OutcomeUnknown(effect)] = input.effect_batch.effects.as_slice() else {
            return Err(LoopError::new("unknown effect batch shape changed"));
        };
        if effect.binding != "external"
            || effect.binding_revision != "1"
            || effect.request != serde_json::json!({"effect": true})
        {
            return Err(LoopError::new("unknown effect input changed"));
        }
        *self
            .observed_unknown
            .lock()
            .map_err(|error| LoopError::new(format!("observation lock poisoned: {error}")))? =
            Some(effect.effect_id);
        Ok(UnknownEffectAbandonment {
            checkpoint: Checkpoint::new(1, serde_json::json!({"phase": "terminal"})),
            events: vec![NewEvent::new(
                "unknown_effect_abandoned",
                serde_json::json!({"effect_id": effect.effect_id}),
            )],
        })
    }
}

struct UnknownAdapter(Arc<AtomicUsize>);

impl EffectAdapter for UnknownAdapter {
    fn invoke(&self, _invocation: EffectInvocation) -> EffectFuture<'_> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::ready(EffectCompletion::OutcomeUnknown))
    }
}

#[tokio::test]
async fn resolve_unknown_effect_advances_operation_and_preserves_unknown_row() {
    let directory = tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let session_id = create_session(&kernel);
    let submitted = kernel
        .submit(
            session_id,
            Command::new(CommandId::new(), serde_json::json!({"mode": "recover"})),
        )
        .expect("submit command");
    let settled_calls = Arc::new(AtomicUsize::new(0));
    let unknown_calls = Arc::new(AtomicUsize::new(0));
    let followup_calls = Arc::new(AtomicUsize::new(0));
    let resolve_calls = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new(
        LoopBinding::new(
            "resolve-unknown-loop",
            "1",
            Arc::new(ResolvingLoop {
                resolve_calls: Arc::clone(&resolve_calls),
                second_wave_unknown: false,
                invalid_accept_steers: false,
            }),
        ),
        1,
        "resolve-config-1",
        vec![
            EffectBinding::new(
                "settled",
                "1",
                Arc::new(CountingSuccessAdapter(Arc::clone(&settled_calls))),
            ),
            EffectBinding::new(
                "unknown",
                "1",
                Arc::new(UnknownAdapter(Arc::clone(&unknown_calls))),
            ),
            EffectBinding::new(
                "followup",
                "1",
                Arc::new(CountingSuccessAdapter(Arc::clone(&followup_calls))),
            ),
        ],
    )
    .expect("valid runtime");

    assert_eq!(
        kernel
            .drive(session_id, &runtime)
            .await
            .expect("drive resolving unknown effect"),
        DriveResult::Finished {
            operation_id: submitted.operation_id,
            outcome: OperationOutcome::Completed,
        }
    );
    assert_eq!(settled_calls.load(Ordering::SeqCst), 1);
    assert_eq!(unknown_calls.load(Ordering::SeqCst), 1);
    assert_eq!(followup_calls.load(Ordering::SeqCst), 1);
    assert_eq!(resolve_calls.load(Ordering::SeqCst), 1);

    let snapshot = kernel.inspect(session_id).expect("inspect resolved op");
    assert_eq!(snapshot.operations[0].status, OperationStatus::Completed);
    assert_eq!(snapshot.operations[0].effect_batches.len(), 2);
    let wave_one = &snapshot.operations[0].effect_batches[0].effects;
    assert_eq!(wave_one.len(), 2);
    assert_eq!(wave_one[0].status, EffectStatus::Settled);
    assert_eq!(wave_one[0].dispatch_count, 1);
    assert_eq!(wave_one[1].status, EffectStatus::OutcomeUnknown);
    assert_eq!(wave_one[1].dispatch_count, 1);
    assert_eq!(wave_one[1].outcome, None);
    let wave_two = &snapshot.operations[0].effect_batches[1].effects;
    assert_eq!(wave_two.len(), 1);
    assert_eq!(wave_two[0].status, EffectStatus::Settled);
    assert_eq!(wave_two[0].dispatch_count, 1);
}

#[tokio::test]
async fn resolve_unknown_effect_rejects_accept_steers() {
    let directory = tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let steer_session = create_session(&kernel);
    kernel
        .submit(
            steer_session,
            Command::new(CommandId::new(), serde_json::json!({"mode": "bad_steers"})),
        )
        .expect("submit invalid steer resolution command");
    let invalid_runtime = Runtime::new(
        LoopBinding::new(
            "resolve-unknown-loop",
            "1",
            Arc::new(ResolvingLoop {
                resolve_calls: Arc::new(AtomicUsize::new(0)),
                second_wave_unknown: false,
                invalid_accept_steers: true,
            }),
        ),
        1,
        "resolve-config-invalid-steers",
        vec![
            EffectBinding::new(
                "settled",
                "1",
                Arc::new(CountingSuccessAdapter(Arc::new(AtomicUsize::new(0)))),
            ),
            EffectBinding::new(
                "unknown",
                "1",
                Arc::new(UnknownAdapter(Arc::new(AtomicUsize::new(0)))),
            ),
            EffectBinding::new(
                "followup",
                "1",
                Arc::new(CountingSuccessAdapter(Arc::new(AtomicUsize::new(0)))),
            ),
        ],
    )
    .expect("valid invalid-steers runtime");
    assert!(matches!(
        kernel.drive(steer_session, &invalid_runtime).await,
        Err(KernelError::InvalidDecision(_))
    ));
    let stuck = kernel.inspect(steer_session).expect("inspect stuck");
    assert_eq!(stuck.operations[0].status, OperationStatus::OutcomeUnknown);
}

#[tokio::test]
async fn wave_one_resolved_then_wave_two_abandoned_is_idempotent() {
    let directory = tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let session_id = create_session(&kernel);
    let submitted = kernel
        .submit(
            session_id,
            Command::new(
                CommandId::new(),
                serde_json::json!({"mode": "recover_then_block"}),
            ),
        )
        .expect("submit command");
    let unknown_calls = Arc::new(AtomicUsize::new(0));
    let resolve_calls = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new(
        LoopBinding::new(
            "resolve-unknown-loop",
            "1",
            Arc::new(ResolvingLoop {
                resolve_calls: Arc::clone(&resolve_calls),
                second_wave_unknown: true,
                invalid_accept_steers: false,
            }),
        ),
        1,
        "resolve-then-block-config",
        vec![
            EffectBinding::new(
                "settled",
                "1",
                Arc::new(CountingSuccessAdapter(Arc::new(AtomicUsize::new(0)))),
            ),
            EffectBinding::new(
                "unknown",
                "1",
                Arc::new(UnknownAdapter(Arc::clone(&unknown_calls))),
            ),
            EffectBinding::new(
                "followup",
                "1",
                Arc::new(UnknownAdapter(Arc::clone(&unknown_calls))),
            ),
        ],
    )
    .expect("valid runtime");

    assert_eq!(
        kernel
            .drive(session_id, &runtime)
            .await
            .expect("drive until wave 2 blocks"),
        DriveResult::Blocked {
            operation_id: submitted.operation_id,
        }
    );
    assert_eq!(resolve_calls.load(Ordering::SeqCst), 2);
    assert_eq!(unknown_calls.load(Ordering::SeqCst), 2);

    let expected = OperationOutcome::Failed {
        reason: ABANDONED_REASON.to_owned(),
    };
    assert_eq!(
        kernel
            .abandon_unknown_effect(session_id, submitted.operation_id, &runtime)
            .expect("abandon wave 2"),
        expected
    );
    assert_eq!(
        kernel
            .abandon_unknown_effect(session_id, submitted.operation_id, &runtime)
            .expect("idempotent retry of wave 2 abandonment"),
        expected
    );
    let snapshot = kernel.inspect(session_id).expect("inspect two-wave op");
    assert_eq!(snapshot.operations[0].effect_batches.len(), 2);
    assert_eq!(
        snapshot.operations[0].effect_batches[0].effects[1].status,
        EffectStatus::OutcomeUnknown
    );
    assert_eq!(
        snapshot.operations[0].effect_batches[1].effects[0].status,
        EffectStatus::OutcomeUnknown
    );
}

struct CountingSuccessAdapter(Arc<AtomicUsize>);

impl EffectAdapter for CountingSuccessAdapter {
    fn invoke(&self, invocation: EffectInvocation) -> EffectFuture<'_> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::ready(
            EffectOutcome::Success(invocation.request).into(),
        ))
    }
}

struct ResolvingLoop {
    resolve_calls: Arc<AtomicUsize>,
    second_wave_unknown: bool,
    invalid_accept_steers: bool,
}

impl LoopPlugin for ResolvingLoop {
    fn decide(&self, input: LoopInput) -> Result<LoopDecision, LoopError> {
        if input.checkpoint.is_none() {
            return Ok(LoopDecision::InvokeEffects {
                checkpoint: Checkpoint::new(1, serde_json::json!({"wave": 1})),
                effects: vec![
                    EffectRequest {
                        binding: "settled".to_owned(),
                        request: serde_json::json!({"child": "first"}),
                        recovery: EffectRecovery::NeverReplay,
                    },
                    EffectRequest {
                        binding: "unknown".to_owned(),
                        request: serde_json::json!({"child": "second"}),
                        recovery: EffectRecovery::NeverReplay,
                    },
                ],
            });
        }
        Ok(LoopDecision::Complete {
            checkpoint: Checkpoint::new(1, serde_json::json!({"done": true})),
            events: vec![NewEvent::new("recovered", serde_json::json!(true))],
        })
    }

    fn resolve_unknown_effect(
        &self,
        input: UnknownEffectInput,
    ) -> Result<Option<LoopDecision>, LoopError> {
        self.resolve_calls.fetch_add(1, Ordering::SeqCst);
        if input.checkpoint.state()["wave"] == serde_json::json!(2) {
            return Ok(None);
        }
        if self.invalid_accept_steers {
            return Ok(Some(LoopDecision::AcceptSteers {
                checkpoint: Checkpoint::new(1, serde_json::json!({"wave": 2})),
                events: vec![NewEvent::new("steer", serde_json::json!(true))],
                steers: vec![CommandId::new()],
            }));
        }
        let [
            EffectFact::Settled(first),
            EffectFact::OutcomeUnknown(second),
        ] = input.effect_batch.effects.as_slice()
        else {
            return Err(LoopError::new("unexpected wave 1 unknown batch facts"));
        };
        if first.binding != "settled" || second.binding != "unknown" {
            return Err(LoopError::new("unexpected wave 1 bindings"));
        }
        Ok(Some(LoopDecision::InvokeEffects {
            checkpoint: Checkpoint::new(1, serde_json::json!({"wave": 2})),
            effects: vec![EffectRequest {
                binding: "followup".to_owned(),
                request: serde_json::json!({
                    "settled": first.request,
                    "unknown": second.request,
                }),
                recovery: if self.second_wave_unknown {
                    EffectRecovery::NeverReplay
                } else {
                    EffectRecovery::SafeToReplay
                },
            }],
        }))
    }

    fn abandon_unknown_effect(
        &self,
        input: UnknownEffectInput,
    ) -> Result<UnknownEffectAbandonment, LoopError> {
        let [EffectFact::OutcomeUnknown(effect)] = input.effect_batch.effects.as_slice() else {
            return Err(LoopError::new("expected wave 2 unknown child"));
        };
        if effect.binding != "followup" {
            return Err(LoopError::new("expected followup binding"));
        }
        Ok(UnknownEffectAbandonment {
            checkpoint: Checkpoint::new(1, serde_json::json!({"abandoned": true})),
            events: vec![NewEvent::new("abandoned_wave_2", serde_json::json!(true))],
        })
    }
}

struct FailAfterEffectLoop;

impl LoopPlugin for FailAfterEffectLoop {
    fn decide(&self, input: LoopInput) -> Result<LoopDecision, LoopError> {
        if input.checkpoint.is_none() {
            return Ok(LoopDecision::InvokeEffects {
                checkpoint: Checkpoint::new(1, serde_json::json!({"step": 1})),
                effects: vec![EffectRequest {
                    binding: "settled".to_owned(),
                    request: serde_json::json!({"k": "v"}),
                    recovery: EffectRecovery::NeverReplay,
                }],
            });
        }
        Ok(LoopDecision::Fail {
            checkpoint: Checkpoint::new(1, serde_json::json!({"failed": true})),
            events: Vec::new(),
            reason: "ordinary loop failure".to_owned(),
        })
    }
}

struct DirectFailResolvingLoop;

impl LoopPlugin for DirectFailResolvingLoop {
    fn decide(&self, _input: LoopInput) -> Result<LoopDecision, LoopError> {
        Ok(LoopDecision::InvokeEffects {
            checkpoint: Checkpoint::new(1, serde_json::json!({"step": 1})),
            effects: vec![EffectRequest {
                binding: "unknown".to_owned(),
                request: serde_json::json!({"k": "v"}),
                recovery: EffectRecovery::NeverReplay,
            }],
        })
    }

    fn resolve_unknown_effect(
        &self,
        _input: UnknownEffectInput,
    ) -> Result<Option<LoopDecision>, LoopError> {
        Ok(Some(LoopDecision::Fail {
            checkpoint: Checkpoint::new(1, serde_json::json!({"failed": true})),
            events: Vec::new(),
            reason: "resolved into ordinary failure".to_owned(),
        }))
    }
}

#[tokio::test]
async fn abandon_unknown_effect_returns_no_unknown_effect_for_ordinary_and_resolved_failures() {
    let directory = tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");

    let ordinary_session = create_session(&kernel);
    let ordinary_op = kernel
        .submit(
            ordinary_session,
            Command::new(CommandId::new(), serde_json::json!({"case": "c1"})),
        )
        .expect("submit ordinary")
        .operation_id;
    let ordinary_rt = Runtime::new(
        LoopBinding::new("ordinary-fail-loop", "1", Arc::new(FailAfterEffectLoop)),
        1,
        "ordinary-fail-config",
        vec![EffectBinding::new(
            "settled",
            "1",
            Arc::new(CountingSuccessAdapter(Arc::new(AtomicUsize::new(0)))),
        )],
    )
    .expect("valid ordinary runtime");
    assert!(matches!(
        kernel.drive(ordinary_session, &ordinary_rt).await,
        Ok(DriveResult::Finished {
            outcome: OperationOutcome::Failed { .. },
            ..
        })
    ));
    assert!(matches!(
        kernel.abandon_unknown_effect(ordinary_session, ordinary_op, &ordinary_rt),
        Err(KernelError::NoUnknownEffect(found)) if found == ordinary_op
    ));

    let resolved_session = create_session(&kernel);
    let resolved_op = kernel
        .submit(
            resolved_session,
            Command::new(CommandId::new(), serde_json::json!({"case": "h1"})),
        )
        .expect("submit resolved")
        .operation_id;
    let resolved_rt = Runtime::new(
        LoopBinding::new(
            "direct-fail-resolve",
            "1",
            Arc::new(DirectFailResolvingLoop),
        ),
        1,
        "direct-fail-resolve-config",
        vec![EffectBinding::new(
            "unknown",
            "1",
            Arc::new(UnknownAdapter(Arc::new(AtomicUsize::new(0)))),
        )],
    )
    .expect("valid resolved runtime");
    assert!(matches!(
        kernel.drive(resolved_session, &resolved_rt).await,
        Ok(DriveResult::Finished {
            outcome: OperationOutcome::Failed { ref reason },
            ..
        }) if reason == "resolved into ordinary failure"
    ));
    assert!(matches!(
        kernel.abandon_unknown_effect(resolved_session, resolved_op, &resolved_rt),
        Err(KernelError::NoUnknownEffect(found)) if found == resolved_op
    ));
}

#[tokio::test]
async fn drive_fails_closed_when_active_unknown_operation_has_terminal_outcome() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let kernel = Kernel::open(&database).expect("open kernel");
    let corrupt_session = create_session(&kernel);
    let corrupt_op = kernel
        .submit(
            corrupt_session,
            Command::new(CommandId::new(), serde_json::json!({"effect": true})),
        )
        .expect("submit corrupt")
        .operation_id;
    let blocking_rt = runtime(
        "config-v1",
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
    );
    assert_eq!(
        kernel
            .drive(corrupt_session, &blocking_rt)
            .await
            .expect("block on unknown"),
        DriveResult::Blocked {
            operation_id: corrupt_op,
        }
    );
    drop(kernel);
    let raw = rusqlite::Connection::open(&database).expect("open raw db");
    raw.execute(
        "UPDATE operations SET outcome_json = ?2 WHERE operation_id = ?1",
        rusqlite::params![
            corrupt_op.to_string(),
            serde_json::to_string(&OperationOutcome::Completed).expect("encode outcome"),
        ],
    )
    .expect("corrupt active outcome_json");
    drop(raw);
    let kernel = Kernel::open(&database).expect("reopen kernel");
    assert!(matches!(
        kernel.drive(corrupt_session, &blocking_rt).await,
        Err(KernelError::Corrupt(_))
    ));
}
