use std::sync::Arc;

use futures_util::{StreamExt as _, stream::FuturesUnordered};

use crate::{
    DriveResult, EffectCompletion, EffectRecovery, Kernel, KernelError, LoopDecision, LoopInput,
    Runtime, SemanticEvent, SessionId, StoreError, StoreErrorKind,
    decision_store::CommittedDecision,
    effect_store::{
        EffectBatchFinish, EffectBatchStart, EffectIntentCommit, NewEffectBatchIntent,
        NewEffectIntent,
    },
    effect_supervision::{SessionDriveLease, supervise_effect},
    operation_phase::OperationPhase,
    operation_store::ActiveOperation,
};

/// Dispatch count at which a live adapter-reported unknown outcome becomes
/// durable instead of being replayed once.
///
/// An adapter-reported unknown is immediately replayed only when it came from
/// the first durable dispatch. Process-loss recovery remains unchanged, so this
/// bound describes live adapter reports only: a process that dies after a second
/// live attempt reports unknown but before that unknown is committed can still
/// dispatch again after restart.
///
/// The compared value is the effect row's total dispatch count, so a replay
/// after process loss has already consumed this budget: an effect that replayed
/// after a crash records its next unknown outcome without another live replay.
const MAX_LIVE_DISPATCHES_BEFORE_UNKNOWN: u64 = 2;

/// Runs synchronous SQLite or loop-plugin work off Tokio worker threads while
/// holding `lease` until `op` returns or unwinds and preserving exact panic
/// propagation for loop panics and test crash points.
async fn run_blocking<T, F>(lease: &SessionDriveLease, op: F) -> Result<T, KernelError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, KernelError> + Send + 'static,
{
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            let task_lease = lease.clone();
            match handle
                .spawn_blocking(move || {
                    let _task_lease = task_lease;
                    op()
                })
                .await
            {
                Ok(result) => result,
                Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
                Err(error) => Err(KernelError::Store(StoreError::message(
                    StoreErrorKind::Sqlite,
                    format!("kernel worker task cancelled: {error}"),
                ))),
            }
        }
        Err(_) => op(),
    }
}

impl Kernel {
    /// Activates and drives one ordered operation to a terminal or blocked boundary.
    ///
    /// # Errors
    ///
    /// Fails closed on ownership, runtime, checkpoint, loop, or durable-state
    /// incompatibility before starting an external effect.
    /// Effect execution also requires this future to be polled inside a Tokio
    /// runtime.
    ///
    /// # Cancellation
    ///
    /// Dropping this future cancels any in-flight adapter invocation. The
    /// process-local session lease and database writer lease remain held until
    /// any in-flight blocking step or adapter cleanup resolves. The next drive
    /// then applies the persisted recovery class if no outcome was durably
    /// settled. [`Kernel::request_cancellation`] instead persists an exact user
    /// request, signals this operation, waits for the same cleanup rule, and
    /// lets the loop close its semantic state before this method returns.
    ///
    /// # Panics
    ///
    /// Propagates a panic from a loop plugin or effect adapter. Durable state
    /// remains at the last committed recovery boundary.
    pub async fn drive(
        &self,
        session_id: SessionId,
        runtime: &Runtime,
    ) -> Result<DriveResult, KernelError> {
        let lease = SessionDriveLease::acquire(&self.running_sessions, &self.database, session_id)?;
        let kernel = self.clone_handle();
        let manifest = runtime.manifest().clone();
        let Some(mut active) =
            run_blocking(&lease, move || kernel.activate(session_id, &manifest)).await?
        else {
            return Ok(DriveResult::Idle);
        };
        lease.bind(active.operation_id)?;
        if &active.manifest != runtime.manifest() {
            return Err(KernelError::RuntimeMismatch);
        }
        #[cfg(test)]
        if active.newly_activated {
            self.crash_if(crate::CrashPoint::ActivationCommitted);
        }
        loop {
            let kernel = self.clone_handle();
            let plugin = Arc::clone(&runtime.plugin);
            let manifest = runtime.manifest().clone();
            let op_id = active.operation_id;
            let cancelled = run_blocking(&lease, move || {
                if let Some(outcome) = kernel.close_requested_cancellation(
                    session_id,
                    op_id,
                    plugin.as_ref(),
                    &manifest,
                )? {
                    return Ok(Some(outcome));
                }
                kernel.verify_events_gapless(session_id)?;
                Ok(None)
            })
            .await?;
            if let Some(outcome) = cancelled {
                return Ok(DriveResult::Finished {
                    operation_id: active.operation_id,
                    outcome,
                });
            }
            if matches!(
                active.phase,
                OperationPhase::EffectIntent | OperationPhase::EffectDispatched
            ) {
                self.drive_effect_phase(session_id, &active, runtime, &lease)
                    .await?;
                let kernel = self.clone_handle();
                active =
                    run_blocking(&lease, move || kernel.load_active(session_id, op_id)).await?;
                continue;
            }
            if active.phase == OperationPhase::OutcomeUnknown {
                if let Some(result) = self
                    .drive_unknown_effect_phase(session_id, active, runtime, &lease)
                    .await?
                {
                    return Ok(result);
                }
                let kernel = self.clone_handle();
                active =
                    run_blocking(&lease, move || kernel.load_active(session_id, op_id)).await?;
                continue;
            }
            if active.phase != OperationPhase::NeedDecision {
                return Err(KernelError::Corrupt(format!(
                    "unsupported active phase `{}`",
                    active.phase.as_str()
                )));
            }
            let kernel = self.clone_handle();
            let plugin = Arc::clone(&runtime.plugin);
            let (active_back, decision) = run_blocking(&lease, move || {
                let scope = plugin.event_scope(active.checkpoint.as_ref());
                let events = kernel.scoped_events(session_id, op_id, scope)?;
                let input = kernel.load_loop_input(session_id, &active, events)?;
                let decision = plugin.decide(input).map_err(KernelError::Loop)?;
                Ok((active, decision))
            })
            .await?;
            active = active_back;
            if let Some(outcome) = self
                .apply_loop_decision(session_id, &active, runtime, decision, &lease)
                .await?
            {
                #[cfg(test)]
                self.crash_if(crate::CrashPoint::TerminalCommitted);
                return Ok(DriveResult::Finished {
                    operation_id: active.operation_id,
                    outcome,
                });
            }
            let kernel = self.clone_handle();
            active = run_blocking(&lease, move || kernel.load_active(session_id, op_id)).await?;
        }
    }

    async fn drive_unknown_effect_phase(
        &self,
        session_id: SessionId,
        active: ActiveOperation,
        runtime: &Runtime,
        lease: &SessionDriveLease,
    ) -> Result<Option<DriveResult>, KernelError> {
        let kernel = self.clone_handle();
        let plugin = Arc::clone(&runtime.plugin);
        let op_id = active.operation_id;
        let (active, resolved) = run_blocking(lease, move || {
            let scope = plugin.event_scope(active.checkpoint.as_ref());
            let events = kernel.scoped_events(session_id, op_id, scope)?;
            let input = kernel.load_unknown_effect_input_for_drive(session_id, &active, events)?;
            let resolved = plugin
                .resolve_unknown_effect(input)
                .map_err(KernelError::Loop)?;
            Ok((active, resolved))
        })
        .await?;
        let Some(decision) = resolved else {
            return Ok(Some(DriveResult::Blocked {
                operation_id: active.operation_id,
            }));
        };
        if let Some(outcome) = self
            .apply_loop_decision(session_id, &active, runtime, decision, lease)
            .await?
        {
            #[cfg(test)]
            self.crash_if(crate::CrashPoint::TerminalCommitted);
            return Ok(Some(DriveResult::Finished {
                operation_id: active.operation_id,
                outcome,
            }));
        }
        Ok(None)
    }

    async fn apply_loop_decision(
        &self,
        session_id: SessionId,
        active: &ActiveOperation,
        runtime: &Runtime,
        decision: LoopDecision,
        lease: &SessionDriveLease,
    ) -> Result<Option<crate::OperationOutcome>, KernelError> {
        let found = decision.checkpoint().schema_version();
        let expected = active.manifest.checkpoint_schema_version;
        if found != expected {
            return Err(KernelError::CheckpointSchemaMismatch { expected, found });
        }
        let op_id = active.operation_id;
        let expected_phase = active.phase;
        let transition_version = active.transition_version;
        if let LoopDecision::InvokeEffects {
            checkpoint,
            effects,
        } = decision
        {
            if effects.is_empty() {
                return Err(KernelError::InvalidDecision(
                    "an effect batch must contain at least one effect".to_owned(),
                ));
            }
            let mut intents = Vec::with_capacity(effects.len());
            for effect in effects {
                let revision = active
                    .manifest
                    .effect_bindings
                    .get(&effect.binding)
                    .ok_or_else(|| KernelError::EffectBindingUnavailable(effect.binding.clone()))?;
                runtime
                    .resolve_effect(&effect.binding, revision)
                    .ok_or_else(|| KernelError::EffectBindingUnavailable(effect.binding.clone()))?;
                intents.push(NewEffectIntent {
                    binding: effect.binding,
                    binding_revision: revision.clone(),
                    request: effect.request,
                    recovery: effect.recovery,
                });
            }
            let intent = NewEffectBatchIntent {
                checkpoint,
                effects: intents,
            };
            let kernel = self.clone_handle();
            let committed = run_blocking(lease, move || {
                kernel.commit_effect_batch_intent(
                    session_id,
                    op_id,
                    expected_phase,
                    transition_version,
                    &intent,
                )
            })
            .await?;
            if committed == EffectIntentCommit::Committed {
                #[cfg(test)]
                self.crash_if(crate::CrashPoint::EffectIntentCommitted);
            }
            return Ok(None);
        }
        let kernel = self.clone_handle();
        let committed = run_blocking(lease, move || {
            kernel.commit_decision(
                session_id,
                op_id,
                expected_phase,
                transition_version,
                decision,
            )
        })
        .await?;
        match committed {
            CommittedDecision::Continue | CommittedDecision::CancellationPending => Ok(None),
            CommittedDecision::Finished(outcome) => Ok(Some(outcome)),
        }
    }

    async fn drive_effect_phase(
        &self,
        session_id: SessionId,
        active: &ActiveOperation,
        runtime: &Runtime,
        lease: &SessionDriveLease,
    ) -> Result<(), KernelError> {
        let op_id = active.operation_id;
        let transition_version = active.transition_version;
        let kernel = self.clone_handle();
        let pending = match run_blocking(lease, move || {
            kernel.prepare_effect_batch(session_id, op_id, transition_version)
        })
        .await?
        {
            EffectBatchStart::Invoke(pending) => pending,
            EffectBatchStart::Settled
            | EffectBatchStart::Blocked
            | EffectBatchStart::CancellationPending => return Ok(()),
        };
        let executor =
            tokio::runtime::Handle::try_current().map_err(|_| KernelError::RuntimeUnavailable)?;
        let batch_id = pending.batch_id;
        let mut resolved = Vec::with_capacity(pending.effects.len());
        for effect in pending.effects {
            if effect.batch_id != batch_id
                || active.manifest.effect_bindings.get(&effect.binding)
                    != Some(&effect.binding_revision)
            {
                return Err(KernelError::Corrupt(
                    "active effect differs from its batch or frozen manifest".to_owned(),
                ));
            }
            let adapter = runtime
                .resolve_effect(&effect.binding, &effect.binding_revision)
                .ok_or_else(|| KernelError::EffectBindingUnavailable(effect.binding.clone()))?;
            resolved.push((effect, adapter));
        }
        #[cfg(test)]
        self.crash_if(crate::CrashPoint::EffectDispatchCommitted);
        let mut attempts = FuturesUnordered::new();
        for (effect, adapter) in resolved {
            let effect_id = effect.effect_id;
            let recovery = effect.recovery;
            let dispatch_count = effect.dispatch_count;
            let expected_transition = effect.transition_version;
            let invocation =
                effect.into_invocation(active.manifest.clone(), lease.effect_cancellation());
            let future = supervise_effect(&executor, adapter, invocation, lease.clone());
            attempts.push(async move {
                (
                    effect_id,
                    recovery,
                    dispatch_count,
                    expected_transition,
                    future.await,
                )
            });
        }
        let (expected_transition, batch_finished) = self
            .settle_effect_attempts(op_id, batch_id, lease, &mut attempts)
            .await?;
        let expected_transition = expected_transition.ok_or_else(|| {
            KernelError::Corrupt("effect batch prepared no child invocations".to_owned())
        })?;
        if batch_finished {
            return Ok(());
        }
        let kernel = self.clone_handle();
        match run_blocking(lease, move || {
            kernel.finish_effect_batch_attempt(session_id, op_id, batch_id, expected_transition)
        })
        .await?
        {
            EffectBatchFinish::Retry
            | EffectBatchFinish::Settled
            | EffectBatchFinish::Blocked
            | EffectBatchFinish::CancellationPending => {}
        }
        Ok(())
    }

    async fn settle_effect_attempts<F>(
        &self,
        op_id: crate::OperationId,
        batch_id: crate::EffectBatchId,
        lease: &SessionDriveLease,
        attempts: &mut FuturesUnordered<F>,
    ) -> Result<(Option<i64>, bool), KernelError>
    where
        F: std::future::Future<
                Output = (
                    crate::EffectId,
                    EffectRecovery,
                    u64,
                    i64,
                    Result<EffectCompletion, KernelError>,
                ),
            >,
    {
        let mut expected_transition = None;
        let mut batch_finished = false;
        while let Some((effect_id, recovery, dispatch_count, transition, completion)) =
            attempts.next().await
        {
            let completion = completion?;
            expected_transition = Some(transition);
            #[cfg(test)]
            self.crash_if(crate::CrashPoint::EffectCompletedBeforeSettlement);
            match completion {
                EffectCompletion::Settled(outcome) => {
                    let kernel = self.clone_handle();
                    batch_finished |= run_blocking(lease, move || {
                        kernel.settle_batch_effect(op_id, batch_id, effect_id, transition, &outcome)
                    })
                    .await?;
                    #[cfg(test)]
                    self.crash_if(crate::CrashPoint::EffectSettlementCommitted);
                }
                EffectCompletion::OutcomeUnknown
                    if recovery == EffectRecovery::SafeToReplay
                        && dispatch_count < MAX_LIVE_DISPATCHES_BEFORE_UNKNOWN => {}
                EffectCompletion::OutcomeUnknown => {
                    let kernel = self.clone_handle();
                    batch_finished |= run_blocking(lease, move || {
                        kernel.record_batch_effect_unknown(op_id, batch_id, effect_id, transition)
                    })
                    .await?;
                }
            }
        }
        Ok((expected_transition, batch_finished))
    }

    fn load_loop_input(
        &self,
        session_id: SessionId,
        active: &ActiveOperation,
        events: Vec<SemanticEvent>,
    ) -> Result<LoopInput, KernelError> {
        let effect_batch = active
            .input_effect_batch_id
            .map(|batch_id| self.load_settled_effect_batch(batch_id, active.operation_id))
            .transpose()?;
        if let Some(batch) = effect_batch.as_ref() {
            for effect in &batch.effects {
                if active.manifest.effect_bindings.get(&effect.binding)
                    != Some(&effect.binding_revision)
                {
                    return Err(KernelError::Corrupt(
                        "settled effect differs from the frozen manifest".to_owned(),
                    ));
                }
            }
        }
        let steers = self.database.with_connection(|connection| {
            crate::steering::pending_steers(connection, session_id, active.command.command_id())
        })?;
        Ok(LoopInput {
            agent_id: active.agent_id,
            session_id,
            operation_id: active.operation_id,
            runtime_manifest: active.manifest.clone(),
            command: active.command.clone(),
            events,
            checkpoint: active.checkpoint.clone(),
            effect_batch,
            steers,
        })
    }
}
