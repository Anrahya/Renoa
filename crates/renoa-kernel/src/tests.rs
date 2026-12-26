use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

use tempfile::tempdir;

mod optimization;
mod request_release;
mod scoped_events;
mod steering;

use crate::{
    AgentId, CancellationId, CancellationInput, CancellationTransition, Checkpoint, Command,
    CommandId, CrashPoint, DriveResult, EffectAdapter, EffectBinding, EffectCompletion, EffectFact,
    EffectFuture, EffectInvocation, EffectOutcome, EffectRecovery, EffectRequest, EffectStatus,
    EventCursor, Kernel, LoopBinding, LoopDecision, LoopError, LoopInput, LoopPlugin, NewEvent,
    OperationOutcome, OperationStatus, Runtime, SessionId, UnknownEffectAbandonment,
    UnknownEffectInput,
};

#[tokio::test]
async fn never_replay_intent_committed_before_dispatch_runs_after_restart() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let (mut kernel, session_id) = kernel_with_command(&database);
    kernel.crash_at(CrashPoint::EffectIntentCommitted);
    let runtime = effect_runtime(EffectRecovery::NeverReplay, Arc::new(NeverCalledAdapter));
    let task = tokio::spawn(async move { kernel.drive(session_id, &runtime).await });
    assert!(task.await.expect_err("injected crash").is_panic());

    let kernel = Kernel::open(&database).expect("reopen kernel");
    let calls = Arc::new(Mutex::new(Vec::new()));
    kernel
        .drive(
            session_id,
            &effect_runtime(
                EffectRecovery::NeverReplay,
                Arc::new(RecordingAdapter(Arc::clone(&calls))),
            ),
        )
        .await
        .expect("dispatch committed intent");
    assert_eq!(calls.lock().expect("calls lock").len(), 1);
    let snapshot = kernel.inspect(session_id).expect("inspect session");
    assert_eq!(
        snapshot.operations[0].effect_batches[0].effects[0].dispatch_count,
        1
    );
    assert_eq!(
        snapshot.operations[0].effect_batches[0].effects[0].status,
        EffectStatus::Settled
    );
}

#[tokio::test]
async fn dispatch_marker_makes_never_replay_recovery_conservatively_unknown() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let (mut kernel, session_id) = kernel_with_command(&database);
    kernel.crash_at(CrashPoint::EffectDispatchCommitted);
    let runtime = effect_runtime(EffectRecovery::NeverReplay, Arc::new(NeverCalledAdapter));
    let task = tokio::spawn(async move { kernel.drive(session_id, &runtime).await });
    assert!(task.await.expect_err("injected crash").is_panic());

    let kernel = Kernel::open(&database).expect("reopen kernel");
    let calls = Arc::new(Mutex::new(Vec::new()));
    assert!(matches!(
        kernel
            .drive(
                session_id,
                &effect_runtime(
                    EffectRecovery::NeverReplay,
                    Arc::new(RecordingAdapter(Arc::clone(&calls))),
                ),
            )
            .await
            .expect("recover dispatch marker"),
        DriveResult::Blocked { .. }
    ));
    assert!(calls.lock().expect("calls lock").is_empty());
    let snapshot = kernel.inspect(session_id).expect("inspect session");
    assert_eq!(
        snapshot.operations[0].effect_batches[0].effects[0].status,
        EffectStatus::OutcomeUnknown
    );
}

#[tokio::test]
async fn batch_restart_replays_only_safe_children_and_preserves_batch_identity() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("batch-restart.sqlite3");
    let (mut kernel, session_id) = kernel_with_command(&database);
    kernel.crash_at(CrashPoint::EffectDispatchCommitted);
    let runtime =
        batch_recovery_runtime(Arc::new(NeverCalledAdapter), Arc::new(NeverCalledAdapter));
    let task = tokio::spawn(async move { kernel.drive(session_id, &runtime).await });
    assert!(task.await.expect_err("injected crash").is_panic());

    let kernel = Kernel::open(&database).expect("reopen kernel");
    let interrupted = kernel
        .inspect(session_id)
        .expect("inspect dispatched batch");
    let operation_id = interrupted.operations[0].operation_id;
    let original_batch = &interrupted.operations[0].effect_batches[0];
    assert_eq!(original_batch.effects.len(), 2);
    assert!(
        original_batch
            .effects
            .iter()
            .all(|effect| effect.status == EffectStatus::DispatchStarted)
    );
    let safe_effect_id = original_batch.effects[0].effect_id;
    let never_effect_id = original_batch.effects[1].effect_id;
    let batch_id = original_batch.batch_id;

    let safe_calls = Arc::new(Mutex::new(Vec::new()));
    assert_eq!(
        kernel
            .drive(
                session_id,
                &batch_recovery_runtime(
                    Arc::new(RecordingAdapter(Arc::clone(&safe_calls))),
                    Arc::new(NeverCalledAdapter),
                ),
            )
            .await
            .expect("recover mixed batch"),
        DriveResult::Blocked { operation_id }
    );
    let safe_calls = safe_calls.lock().expect("safe calls lock");
    assert_eq!(safe_calls.len(), 1);
    assert_eq!(safe_calls[0].batch_id, batch_id);
    assert_eq!(safe_calls[0].effect_id, safe_effect_id);
    drop(safe_calls);

    let recovered = kernel.inspect(session_id).expect("inspect recovered batch");
    let recovered_batch = &recovered.operations[0].effect_batches[0];
    assert_eq!(recovered_batch.batch_id, batch_id);
    assert_eq!(recovered_batch.effects[0].effect_id, safe_effect_id);
    assert_eq!(recovered_batch.effects[0].status, EffectStatus::Settled);
    assert_eq!(recovered_batch.effects[0].dispatch_count, 2);
    assert_eq!(recovered_batch.effects[1].effect_id, never_effect_id);
    assert_eq!(
        recovered_batch.effects[1].status,
        EffectStatus::OutcomeUnknown
    );
    assert_eq!(recovered_batch.effects[1].dispatch_count, 1);
}

#[tokio::test]
async fn cancellation_of_committed_intent_proves_the_effect_never_dispatched() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("cancel-intent.sqlite3");
    let (mut kernel, session_id) = kernel_with_command(&database);
    kernel.crash_at(CrashPoint::EffectIntentCommitted);
    let runtime = effect_runtime(EffectRecovery::NeverReplay, Arc::new(NeverCalledAdapter));
    let task = tokio::spawn(async move { kernel.drive(session_id, &runtime).await });
    assert!(task.await.expect_err("injected crash").is_panic());

    let kernel = Kernel::open(&database).expect("reopen kernel");
    let operation_id = kernel
        .inspect(session_id)
        .expect("inspect intent")
        .operations[0]
        .operation_id;
    kernel
        .request_cancellation(session_id, operation_id, CancellationId::new())
        .expect("request cancellation");
    assert_eq!(
        kernel
            .drive(
                session_id,
                &effect_runtime(EffectRecovery::NeverReplay, Arc::new(NeverCalledAdapter)),
            )
            .await
            .expect("close cancellation"),
        DriveResult::Finished {
            operation_id,
            outcome: OperationOutcome::Cancelled,
        }
    );
    let snapshot = kernel.inspect(session_id).expect("inspect cancellation");
    assert_eq!(snapshot.operations[0].status, OperationStatus::Cancelled);
    assert_eq!(
        snapshot.operations[0].effect_batches[0].effects[0].status,
        EffectStatus::IntentCommitted
    );
    assert_eq!(
        snapshot.operations[0].effect_batches[0].effects[0].dispatch_count,
        0
    );
}

#[tokio::test]
async fn cancellation_after_a_dispatch_crash_never_replays_the_effect() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("cancel-dispatch.sqlite3");
    let (mut kernel, session_id) = kernel_with_command(&database);
    kernel.crash_at(CrashPoint::EffectDispatchCommitted);
    let runtime = effect_runtime(EffectRecovery::SafeToReplay, Arc::new(NeverCalledAdapter));
    let task = tokio::spawn(async move { kernel.drive(session_id, &runtime).await });
    assert!(task.await.expect_err("injected crash").is_panic());

    let kernel = Kernel::open(&database).expect("reopen kernel");
    let operation_id = kernel
        .inspect(session_id)
        .expect("inspect dispatch")
        .operations[0]
        .operation_id;
    kernel
        .request_cancellation(session_id, operation_id, CancellationId::new())
        .expect("request cancellation");
    kernel
        .drive(
            session_id,
            &effect_runtime(EffectRecovery::SafeToReplay, Arc::new(NeverCalledAdapter)),
        )
        .await
        .expect("close cancellation without replay");
    let snapshot = kernel.inspect(session_id).expect("inspect cancellation");
    assert_eq!(snapshot.operations[0].status, OperationStatus::Cancelled);
    assert_eq!(
        snapshot.operations[0].effect_batches[0].effects[0].status,
        EffectStatus::OutcomeUnknown
    );
    assert_eq!(
        snapshot.operations[0].effect_batches[0].effects[0].dispatch_count,
        1
    );
}

#[tokio::test]
async fn completed_before_settlement_safe_effect_replays_exactly() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let (mut kernel, session_id) = kernel_with_command(&database);
    let first_calls = Arc::new(Mutex::new(Vec::new()));
    kernel.crash_at(CrashPoint::EffectCompletedBeforeSettlement);
    let runtime = effect_runtime(
        EffectRecovery::SafeToReplay,
        Arc::new(RecordingAdapter(Arc::clone(&first_calls))),
    );
    let task = tokio::spawn(async move { kernel.drive(session_id, &runtime).await });
    assert!(task.await.expect_err("injected crash").is_panic());
    let first = first_calls.lock().expect("calls lock")[0].clone();

    let kernel = Kernel::open(&database).expect("reopen kernel");
    let replay_calls = Arc::new(Mutex::new(Vec::new()));
    kernel
        .drive(
            session_id,
            &effect_runtime(
                EffectRecovery::SafeToReplay,
                Arc::new(RecordingAdapter(Arc::clone(&replay_calls))),
            ),
        )
        .await
        .expect("recover completed effect");
    let replay_calls = replay_calls.lock().expect("calls lock");
    assert_eq!(replay_calls.len(), 1);
    assert_eq!(replay_calls[0].effect_id, first.effect_id);
    assert_eq!(replay_calls[0].request, first.request);
}

#[tokio::test]
async fn settlement_commit_survives_without_repeating_the_effect() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let (mut kernel, session_id) = kernel_with_command(&database);
    let calls = Arc::new(Mutex::new(Vec::new()));
    kernel.crash_at(CrashPoint::EffectSettlementCommitted);
    let runtime = effect_runtime(
        EffectRecovery::SafeToReplay,
        Arc::new(RecordingAdapter(Arc::clone(&calls))),
    );
    let task = tokio::spawn(async move { kernel.drive(session_id, &runtime).await });
    assert!(task.await.expect_err("injected crash").is_panic());

    let kernel = Kernel::open(&database).expect("reopen kernel");
    let snapshot = kernel.inspect(session_id).expect("inspect settlement");
    assert_eq!(
        snapshot.operations[0].effect_batches[0].effects[0].status,
        EffectStatus::Settled
    );
    assert!(
        kernel
            .events_after(session_id, EventCursor::START)
            .expect("read events")
            .events
            .is_empty()
    );
    kernel
        .drive(
            session_id,
            &effect_runtime(EffectRecovery::SafeToReplay, Arc::new(NeverCalledAdapter)),
        )
        .await
        .expect("consume settled result");
    assert_eq!(calls.lock().expect("calls lock").len(), 1);
}

#[tokio::test]
async fn abandonment_commit_survives_a_lost_reply_without_duplicate_events() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("abandonment.sqlite3");
    let (mut kernel, session_id) = kernel_with_command(&database);
    let runtime = effect_runtime(EffectRecovery::NeverReplay, Arc::new(UnknownAdapter));
    let blocked = kernel
        .drive(session_id, &runtime)
        .await
        .expect("drive unknown effect");
    let DriveResult::Blocked { operation_id } = blocked else {
        panic!("unknown effect must block")
    };
    kernel.crash_at(CrashPoint::UnknownEffectAbandonmentCommitted);
    let lost_reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        kernel.abandon_unknown_effect(session_id, operation_id, &runtime)
    }));
    assert!(lost_reply.is_err());
    drop(kernel);

    let kernel = Kernel::open(&database).expect("reopen kernel");
    let outcome = kernel
        .abandon_unknown_effect(session_id, operation_id, &runtime)
        .expect("recover committed abandonment");
    assert!(matches!(
        outcome,
        OperationOutcome::Failed { ref reason }
            if reason == "effect outcome is unknown; operation was abandoned"
    ));
    assert_eq!(
        kernel
            .events_after(session_id, EventCursor::START)
            .expect("read abandonment event")
            .events
            .len(),
        1
    );
}

#[tokio::test]
async fn cancellation_commit_survives_a_lost_reply_without_duplicate_events() {
    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("cancel-commit.sqlite3");
    let (mut kernel, session_id) = kernel_with_command(&database);
    kernel.crash_at(CrashPoint::EffectIntentCommitted);
    let runtime = effect_runtime(EffectRecovery::NeverReplay, Arc::new(NeverCalledAdapter));
    let task = tokio::spawn(async move { kernel.drive(session_id, &runtime).await });
    assert!(task.await.expect_err("intent crash").is_panic());

    let mut kernel = Kernel::open(&database).expect("reopen kernel");
    let operation_id = kernel
        .inspect(session_id)
        .expect("inspect intent")
        .operations[0]
        .operation_id;
    let cancellation_id = CancellationId::new();
    kernel
        .request_cancellation(session_id, operation_id, cancellation_id)
        .expect("request cancellation");
    kernel.crash_at(CrashPoint::CancellationCommitted);
    let runtime = effect_runtime(EffectRecovery::NeverReplay, Arc::new(NeverCalledAdapter));
    let task = tokio::spawn(async move { kernel.drive(session_id, &runtime).await });
    assert!(task.await.expect_err("lost cancellation reply").is_panic());

    let kernel = Kernel::open(&database).expect("reopen committed cancellation");
    kernel
        .request_cancellation(session_id, operation_id, cancellation_id)
        .expect("retry cancellation request");
    let snapshot = kernel.inspect(session_id).expect("inspect cancellation");
    assert_eq!(snapshot.operations[0].status, OperationStatus::Cancelled);
    assert_eq!(
        kernel
            .events_after(session_id, EventCursor::START)
            .expect("read cancellation event")
            .events
            .len(),
        1
    );
}

#[tokio::test]
async fn activation_and_terminal_commits_are_recovered_without_duplicate_loop_work() {
    let directory = tempdir().expect("temporary directory");
    let activation_database = directory.path().join("activation.sqlite3");
    let (mut kernel, session_id) = kernel_with_command(&activation_database);
    let calls = Arc::new(AtomicUsize::new(0));
    kernel.crash_at(CrashPoint::ActivationCommitted);
    let runtime = completing_runtime(Arc::clone(&calls));
    let task = tokio::spawn(async move { kernel.drive(session_id, &runtime).await });
    assert!(task.await.expect_err("activation crash").is_panic());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let kernel = Kernel::open(&activation_database).expect("reopen activation kernel");
    kernel
        .drive(session_id, &completing_runtime(Arc::clone(&calls)))
        .await
        .expect("recover activation");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let terminal_database = directory.path().join("terminal.sqlite3");
    let (mut kernel, session_id) = kernel_with_command(&terminal_database);
    kernel.crash_at(CrashPoint::TerminalCommitted);
    let runtime = completing_runtime(Arc::new(AtomicUsize::new(0)));
    let task = tokio::spawn(async move { kernel.drive(session_id, &runtime).await });
    assert!(task.await.expect_err("terminal crash").is_panic());
    let kernel = Kernel::open(&terminal_database).expect("reopen terminal kernel");
    assert_eq!(
        kernel
            .drive(
                session_id,
                &completing_runtime(Arc::new(AtomicUsize::new(0))),
            )
            .await
            .expect("settled operation is idle"),
        DriveResult::Idle
    );
    assert_eq!(
        kernel
            .events_after(session_id, EventCursor::START)
            .expect("read event")
            .events
            .len(),
        1
    );
}

#[tokio::test]
async fn command_standing_follows_admission_and_outcome() {
    let directory = tempdir().expect("temporary directory");
    let kernel = Kernel::open(directory.path().join("kernel.sqlite3")).expect("open kernel");
    let agent_id = AgentId::new();
    let session_id = SessionId::new();
    kernel.create_agent(agent_id).expect("create agent");
    kernel
        .create_session(session_id, agent_id)
        .expect("create session");
    let (first, second) = (CommandId::new(), CommandId::new());
    let standing = |command| {
        let standing = kernel
            .command_standing(session_id, command)
            .expect("standing");
        (standing.admitted, standing.other_unfinished)
    };
    assert_eq!(standing(first), (false, false), "an empty session");

    kernel
        .submit(session_id, Command::new(first, serde_json::json!({})))
        .expect("submit command");
    assert_eq!(
        standing(first),
        (true, false),
        "its own operation is not another"
    );
    assert_eq!(standing(second), (false, true), "the first is unfinished");

    kernel
        .drive(
            session_id,
            &completing_runtime(Arc::new(AtomicUsize::new(0))),
        )
        .await
        .expect("complete the first");
    assert_eq!(standing(first), (true, false));
    assert_eq!(
        standing(second),
        (false, false),
        "a finished one does not count"
    );
    let missing = SessionId::new();
    assert!(
        matches!(
            kernel.command_standing(missing, first),
            Err(crate::KernelError::SessionNotFound(session)) if session == missing
        ),
        "a session the kernel does not hold is not found, as in `inspect`"
    );
}

/// The outcome the kernel stores with each phase. A new phase fails to
/// compile here until it is decided, and the walk below checks the list
/// against the phases the schema stores.
fn outcome_stored_with(phase: crate::operation_phase::OperationPhase) -> Option<OperationOutcome> {
    use crate::operation_phase::OperationPhase as Phase;
    match phase {
        Phase::Queued
        | Phase::NeedDecision
        | Phase::EffectIntent
        | Phase::EffectDispatched
        | Phase::OutcomeUnknown => None,
        Phase::Waiting => Some(OperationOutcome::WaitingForInput),
        Phase::Completed => Some(OperationOutcome::Completed),
        Phase::Failed => Some(OperationOutcome::Failed {
            reason: "failed".to_owned(),
        }),
        Phase::Cancelled => Some(OperationOutcome::Cancelled),
    }
}

#[test]
fn command_standing_and_exclusive_admission_agree_in_every_phase() {
    use crate::operation_phase::OperationPhase as Phase;
    let phases = [
        Phase::Queued,
        Phase::NeedDecision,
        Phase::EffectIntent,
        Phase::EffectDispatched,
        Phase::OutcomeUnknown,
        Phase::Waiting,
        Phase::Completed,
        Phase::Failed,
        Phase::Cancelled,
    ];
    let directory = tempdir().expect("temporary directory");
    let mut stored = Vec::new();
    for (index, phase) in phases.into_iter().enumerate() {
        let (kernel, session_id) = kernel_with_command(&directory.path().join(format!("{index}")));
        kernel
            .database
            .with_connection(|connection| {
                if index == 0 {
                    let schema: String = connection
                        .query_row(
                            "SELECT sql FROM sqlite_master WHERE name = 'operations'",
                            [],
                            |row| row.get(0),
                        )
                        .expect("operations schema");
                    let listed = &schema[schema.find("phase IN (").expect("phase check") + 10..];
                    stored = listed[..listed.find(')').expect("phase list")]
                        .split(',')
                        .map(|phase| phase.trim().trim_matches('\'').to_owned())
                        .collect();
                }
                let outcome = outcome_stored_with(phase)
                    .map(|outcome| serde_json::to_string(&outcome).expect("outcome json"));
                connection
                    .execute(
                        "UPDATE operations SET phase = ?1, outcome_json = ?2",
                        rusqlite::params![phase.as_str(), outcome],
                    )
                    .expect("set the phase");
                Ok(())
            })
            .expect("connection");
        let probe = CommandId::new();
        let standing = kernel
            .command_standing(session_id, probe)
            .expect("standing")
            .other_unfinished;
        let refused =
            match kernel.submit_exclusive(session_id, Command::new(probe, serde_json::json!({}))) {
                Err(crate::KernelError::UnfinishedOperation { .. }) => true,
                Ok(_) => false,
                Err(error) => panic!("{phase:?}: {error}"),
            };
        assert_eq!(
            standing, refused,
            "{phase:?}: standing and admission differ"
        );
        assert_eq!(
            standing,
            outcome_stored_with(phase).is_none(),
            "{phase:?}: an operation is unfinished exactly while it has no outcome"
        );
    }
    let walked: Vec<_> = phases.iter().map(|phase| phase.as_str()).collect();
    assert_eq!(
        stored, walked,
        "the walk covers every phase the schema stores"
    );
}

fn kernel_with_command(path: &std::path::Path) -> (Kernel, SessionId) {
    let kernel = Kernel::open(path).expect("open kernel");
    let agent_id = AgentId::new();
    let session_id = SessionId::new();
    kernel.create_agent(agent_id).expect("create agent");
    kernel
        .create_session(session_id, agent_id)
        .expect("create session");
    kernel
        .submit(
            session_id,
            Command::new(CommandId::new(), serde_json::json!({"work": "exact"})),
        )
        .expect("submit command");
    (kernel, session_id)
}

fn effect_runtime(recovery: EffectRecovery, adapter: Arc<dyn EffectAdapter>) -> Runtime {
    Runtime::new(
        LoopBinding::new("effect-loop", "1", Arc::new(EffectLoop(recovery))),
        1,
        "effect-config-1",
        vec![EffectBinding::new("external", "1", adapter)],
    )
    .expect("valid runtime")
}

fn batch_recovery_runtime(
    safe_adapter: Arc<dyn EffectAdapter>,
    never_adapter: Arc<dyn EffectAdapter>,
) -> Runtime {
    Runtime::new(
        LoopBinding::new("batch-recovery-loop", "1", Arc::new(BatchRecoveryLoop)),
        1,
        "batch-recovery-config-1",
        vec![
            EffectBinding::new("safe", "1", safe_adapter),
            EffectBinding::new("never", "1", never_adapter),
        ],
    )
    .expect("valid runtime")
}

struct EffectLoop(EffectRecovery);

impl LoopPlugin for EffectLoop {
    fn decide(&self, input: LoopInput) -> Result<LoopDecision, LoopError> {
        if let Some(batch) = input.effect_batch {
            let [effect] =
                <[_; 1]>::try_from(batch.effects).expect("test loop receives one settled effect");
            Ok(LoopDecision::Complete {
                checkpoint: Checkpoint::new(1, serde_json::json!({"done": true})),
                events: vec![crate::NewEvent::new(
                    "result",
                    serde_json::to_value(effect.outcome).expect("serialize outcome"),
                )],
            })
        } else {
            Ok(LoopDecision::InvokeEffects {
                checkpoint: Checkpoint::new(1, serde_json::json!({"requested": true})),
                effects: vec![EffectRequest {
                    binding: "external".to_owned(),
                    request: input.command.content().clone(),
                    recovery: self.0,
                }],
            })
        }
    }

    fn abandon_unknown_effect(
        &self,
        input: UnknownEffectInput,
    ) -> Result<UnknownEffectAbandonment, LoopError> {
        let effect_id = match &input.effect_batch.effects[0] {
            EffectFact::OutcomeUnknown(effect) => effect.effect_id,
            other => panic!("unexpected abandonment fact: {other:?}"),
        };
        Ok(UnknownEffectAbandonment {
            checkpoint: Checkpoint::new(1, serde_json::json!({"abandoned": true})),
            events: vec![NewEvent::new(
                "abandoned",
                serde_json::json!({"effect_id": effect_id}),
            )],
        })
    }

    fn cancel_operation(
        &self,
        input: CancellationInput,
    ) -> Result<CancellationTransition, LoopError> {
        let effect_state = match input
            .effect_batch
            .as_ref()
            .and_then(|batch| batch.effects.first())
        {
            Some(EffectFact::NotDispatched(_)) => "not_dispatched",
            Some(EffectFact::Settled(_)) => "settled",
            Some(EffectFact::OutcomeUnknown(_)) => "outcome_unknown",
            None => "none",
        };
        Ok(CancellationTransition {
            checkpoint: Checkpoint::new(1, serde_json::json!({"cancelled": true})),
            events: vec![NewEvent::new(
                "cancelled",
                serde_json::json!({"effect": effect_state}),
            )],
        })
    }
}

struct BatchRecoveryLoop;

impl LoopPlugin for BatchRecoveryLoop {
    fn abandon_unknown_effect(
        &self,
        _input: UnknownEffectInput,
    ) -> Result<UnknownEffectAbandonment, LoopError> {
        Ok(UnknownEffectAbandonment {
            checkpoint: Checkpoint::new(1, serde_json::json!({"abandoned": true})),
            events: Vec::new(),
        })
    }

    fn decide(&self, input: LoopInput) -> Result<LoopDecision, LoopError> {
        if input.effect_batch.is_some() {
            return Ok(LoopDecision::Complete {
                checkpoint: Checkpoint::new(1, serde_json::json!({"done": true})),
                events: Vec::new(),
            });
        }
        Ok(LoopDecision::InvokeEffects {
            checkpoint: Checkpoint::new(1, serde_json::json!({"requested": true})),
            effects: vec![
                EffectRequest {
                    binding: "safe".to_owned(),
                    request: serde_json::json!({"kind": "safe"}),
                    recovery: EffectRecovery::SafeToReplay,
                },
                EffectRequest {
                    binding: "never".to_owned(),
                    request: serde_json::json!({"kind": "never"}),
                    recovery: EffectRecovery::NeverReplay,
                },
            ],
        })
    }
}

struct RecordingAdapter(Arc<Mutex<Vec<EffectInvocation>>>);

impl EffectAdapter for RecordingAdapter {
    fn invoke(&self, invocation: EffectInvocation) -> EffectFuture<'_> {
        self.0.lock().expect("calls lock").push(invocation);
        Box::pin(std::future::ready(
            EffectOutcome::Success(serde_json::json!({"ok": true})).into(),
        ))
    }
}

struct NeverCalledAdapter;

impl EffectAdapter for NeverCalledAdapter {
    fn invoke(&self, _invocation: EffectInvocation) -> EffectFuture<'_> {
        panic!("adapter must not be invoked")
    }
}

struct UnknownAdapter;

impl EffectAdapter for UnknownAdapter {
    fn invoke(&self, _invocation: EffectInvocation) -> EffectFuture<'_> {
        Box::pin(std::future::ready(EffectCompletion::OutcomeUnknown))
    }
}

fn completing_runtime(calls: Arc<AtomicUsize>) -> Runtime {
    Runtime::new(
        LoopBinding::new("complete-loop", "1", Arc::new(CompletingLoop(calls))),
        1,
        "complete-config-1",
        Vec::new(),
    )
    .expect("valid runtime")
}

struct CompletingLoop(Arc<AtomicUsize>);

impl LoopPlugin for CompletingLoop {
    fn decide(&self, _input: LoopInput) -> Result<LoopDecision, LoopError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(LoopDecision::Complete {
            checkpoint: Checkpoint::new(1, serde_json::json!({"done": true})),
            events: vec![crate::NewEvent::new("done", serde_json::json!(true))],
        })
    }
}

#[tokio::test]
async fn crash_after_dispatch_marker_resolves_unknown_effect_without_replay() {
    struct CrashResolvingLoop;

    impl LoopPlugin for CrashResolvingLoop {
        fn decide(&self, input: LoopInput) -> Result<LoopDecision, LoopError> {
            if input.checkpoint.is_none() {
                return Ok(LoopDecision::InvokeEffects {
                    checkpoint: Checkpoint::new(1, serde_json::json!({"stage": "effect"})),
                    effects: vec![EffectRequest {
                        binding: "effect".to_owned(),
                        request: serde_json::json!({"step": 1}),
                        recovery: EffectRecovery::NeverReplay,
                    }],
                });
            }
            Ok(LoopDecision::Complete {
                checkpoint: Checkpoint::new(1, serde_json::json!({"stage": "done"})),
                events: vec![NewEvent::new("completed", serde_json::json!(true))],
            })
        }

        fn resolve_unknown_effect(
            &self,
            input: UnknownEffectInput,
        ) -> Result<Option<LoopDecision>, LoopError> {
            let [EffectFact::OutcomeUnknown(effect)] = input.effect_batch.effects.as_slice() else {
                return Err(LoopError::new("expected single unknown effect"));
            };
            if effect.binding != "effect" {
                return Err(LoopError::new("unexpected unknown binding"));
            }
            Ok(Some(LoopDecision::InvokeEffects {
                checkpoint: Checkpoint::new(1, serde_json::json!({"stage": "followup"})),
                effects: vec![EffectRequest {
                    binding: "followup".to_owned(),
                    request: serde_json::json!({"recovered": true}),
                    recovery: EffectRecovery::SafeToReplay,
                }],
            }))
        }
    }

    let directory = tempdir().expect("temporary directory");
    let database = directory.path().join("kernel.sqlite3");
    let (mut kernel, session_id) = kernel_with_command(&database);
    kernel.crash_at(CrashPoint::EffectDispatchCommitted);
    let first_runtime = Runtime::new(
        LoopBinding::new("crash-resolve-loop", "1", Arc::new(CrashResolvingLoop)),
        1,
        "crash-resolve-config",
        vec![
            EffectBinding::new("effect", "1", Arc::new(NeverCalledAdapter)),
            EffectBinding::new("followup", "1", Arc::new(NeverCalledAdapter)),
        ],
    )
    .expect("valid runtime");
    let task = tokio::spawn(async move { kernel.drive(session_id, &first_runtime).await });
    assert!(task.await.expect_err("injected crash").is_panic());

    let kernel = Kernel::open(&database).expect("reopen kernel");
    let followup_calls = Arc::new(Mutex::new(Vec::new()));
    let recovered_runtime = Runtime::new(
        LoopBinding::new("crash-resolve-loop", "1", Arc::new(CrashResolvingLoop)),
        1,
        "crash-resolve-config",
        vec![
            EffectBinding::new("effect", "1", Arc::new(NeverCalledAdapter)),
            EffectBinding::new(
                "followup",
                "1",
                Arc::new(RecordingAdapter(Arc::clone(&followup_calls))),
            ),
        ],
    )
    .expect("valid recovered runtime");
    assert!(matches!(
        kernel
            .drive(session_id, &recovered_runtime)
            .await
            .expect("recover and resolve unknown effect"),
        DriveResult::Finished {
            outcome: OperationOutcome::Completed,
            ..
        }
    ));
    assert_eq!(followup_calls.lock().expect("followup calls").len(), 1);
    let snapshot = kernel.inspect(session_id).expect("inspect session");
    assert_eq!(snapshot.operations[0].effect_batches.len(), 2);
    assert_eq!(
        snapshot.operations[0].effect_batches[0].effects[0].status,
        EffectStatus::OutcomeUnknown
    );
    assert_eq!(
        snapshot.operations[0].effect_batches[0].effects[0].dispatch_count,
        1
    );
    assert_eq!(
        snapshot.operations[0].effect_batches[1].effects[0].status,
        EffectStatus::Settled
    );
}
