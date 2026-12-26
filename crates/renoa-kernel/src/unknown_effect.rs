mod batch_state;

use rusqlite::{OptionalExtension, TransactionBehavior, params};

use self::batch_state::validate_unknown_batch_facts;
pub(crate) use self::batch_state::{
    RESOLVED_UNKNOWN_BATCHES, record_resolved_unknown_batch, require_resolved_table_installed,
    require_unknown_batch_unchanged,
};
use crate::{
    AgentId, Kernel, KernelError, OperationId, OperationOutcome, Runtime, RuntimeManifest,
    SemanticEvent, SessionId, UnknownEffectAbandonment, UnknownEffectInput,
    admission::{from_sql_integer, parse_agent_id, parse_operation_id},
    cancellation::cancellation_requested,
    decision_store::append_events,
    effect_store::{load_effect_batch_facts, parse_effect_batch_id},
    effect_supervision::SessionDriveLease,
    events::{load_scoped_event_page, validate_new_events, verify_session_events_gapless},
    operation_phase::OperationPhase,
    operation_store::{ActiveOperation, StoredOperation, load_operation},
    runtime::require_compatible_checkpoint,
    schema::{json_error, sqlite_error},
};

const ABANDONED_REASON: &str = "effect outcome is unknown; operation was abandoned";

struct PendingAbandonment {
    input: UnknownEffectInput,
    manifest: RuntimeManifest,
    transition_version: i64,
    event_high_water: u64,
}

enum UnknownEffectState {
    Pending(Box<PendingAbandonment>),
    AlreadyAbandoned { outcome: OperationOutcome },
}

impl Kernel {
    /// Explicitly closes an operation whose effect batch has an unknown child.
    ///
    /// The kernel validates the exact active operation, frozen runtime, gapless
    /// semantic history, checkpoint, batch identity, and ordered child facts
    /// before asking the loop to close its own state. Unknown children are never
    /// invoked or rewritten as definite outcomes, and settled siblings remain
    /// unchanged.
    ///
    /// Repeating this call after a committed abandonment returns the same
    /// terminal outcome without appending duplicate events.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::NoUnknownEffect`] when the operation has no
    /// unknown batch to abandon. All compatibility, ownership, corruption,
    /// loop, and storage failures leave the operation blocked.
    pub fn abandon_unknown_effect(
        &self,
        session_id: SessionId,
        operation_id: OperationId,
        runtime: &Runtime,
    ) -> Result<OperationOutcome, KernelError> {
        let _lease =
            SessionDriveLease::acquire(&self.running_sessions, &self.database, session_id)?;
        match self.load_unknown_effect_state(session_id, operation_id, runtime)? {
            UnknownEffectState::AlreadyAbandoned { outcome } => Ok(outcome),
            UnknownEffectState::Pending(pending) => {
                let PendingAbandonment {
                    input,
                    manifest,
                    transition_version,
                    event_high_water,
                } = *pending;
                let abandonment = runtime
                    .plugin
                    .abandon_unknown_effect(input)
                    .map_err(KernelError::Loop)?;
                require_compatible_checkpoint(&manifest, Some(&abandonment.checkpoint))?;
                validate_new_events(&abandonment.events)?;
                let outcome = self.commit_unknown_effect_abandonment(
                    session_id,
                    operation_id,
                    transition_version,
                    event_high_water,
                    &abandonment,
                )?;
                #[cfg(test)]
                self.crash_if(crate::CrashPoint::UnknownEffectAbandonmentCommitted);
                Ok(outcome)
            }
        }
    }

    pub(crate) fn load_unknown_effect_input_for_drive(
        &self,
        session_id: SessionId,
        active: &ActiveOperation,
        events: Vec<SemanticEvent>,
    ) -> Result<UnknownEffectInput, KernelError> {
        if active.input_effect_batch_id.is_some() {
            return Err(KernelError::Corrupt(
                "unknown-effect operation contains settled input".to_owned(),
            ));
        }
        let checkpoint = active.checkpoint.clone().ok_or_else(|| {
            KernelError::Corrupt("unknown-effect operation has no checkpoint".to_owned())
        })?;
        let batch_id = active.current_effect_batch_id.ok_or_else(|| {
            KernelError::Corrupt("unknown-effect operation has no current effect batch".to_owned())
        })?;
        let effect_batch = self.database.with_connection(|connection| {
            let validated_batch = require_unknown_batch_unchanged(
                connection,
                session_id,
                active.operation_id,
                active.transition_version,
            )?;
            if validated_batch != batch_id {
                return Err(KernelError::Corrupt(
                    "unknown-effect operation batch pointer disagreed".to_owned(),
                ));
            }
            load_effect_batch_facts(
                connection,
                active.operation_id,
                batch_id,
                Some(&active.manifest),
            )
        })?;
        validate_unknown_batch_facts(
            &effect_batch,
            "unknown operation and effect batch states disagree",
        )?;
        Ok(UnknownEffectInput {
            agent_id: active.agent_id,
            session_id,
            operation_id: active.operation_id,
            command: active.command.clone(),
            events,
            checkpoint,
            effect_batch,
        })
    }

    fn load_unknown_effect_state(
        &self,
        session_id: SessionId,
        operation_id: OperationId,
        runtime: &Runtime,
    ) -> Result<UnknownEffectState, KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            let (agent_id, active_operation_id) = transaction
                .query_row(
                    "SELECT agent_id, active_operation_id FROM sessions WHERE session_id = ?1",
                    [session_id.to_string()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                )
                .optional()
                .map_err(sqlite_error)?
                .ok_or(KernelError::SessionNotFound(session_id))?;
            let stored = load_operation(&transaction, session_id, operation_id)?
                .ok_or(KernelError::NoUnknownEffect(operation_id))?;
            let phase = stored.phase;
            let state = match phase {
                OperationPhase::OutcomeUnknown => load_pending_abandonment(
                    &transaction,
                    parse_agent_id(&agent_id)?,
                    session_id,
                    operation_id,
                    active_operation_id.as_deref(),
                    stored,
                    runtime,
                )?,
                OperationPhase::Failed => load_prior_abandonment(
                    &transaction,
                    session_id,
                    operation_id,
                    active_operation_id.as_deref(),
                    stored,
                    runtime,
                )?,
                OperationPhase::Queued
                | OperationPhase::NeedDecision
                | OperationPhase::EffectIntent
                | OperationPhase::EffectDispatched
                | OperationPhase::Waiting
                | OperationPhase::Completed
                | OperationPhase::Cancelled => {
                    return Err(KernelError::NoUnknownEffect(operation_id));
                }
            };
            transaction.commit().map_err(sqlite_error)?;
            Ok(state)
        })
    }

    fn commit_unknown_effect_abandonment(
        &self,
        session_id: SessionId,
        operation_id: OperationId,
        expected_transition: i64,
        expected_event_high_water: u64,
        abandonment: &UnknownEffectAbandonment,
    ) -> Result<OperationOutcome, KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            if cancellation_requested(&transaction, session_id, operation_id)? {
                return Err(KernelError::CancellationPending(operation_id));
            }
            let event_high_water = transaction
                .query_row(
                    "SELECT next_event_sequence FROM sessions
                     WHERE session_id = ?1 AND active_operation_id = ?2",
                    params![session_id.to_string(), operation_id.to_string()],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(sqlite_error)?
                .ok_or_else(|| {
                    KernelError::Corrupt(
                        "unknown-effect operation no longer owns its session".to_owned(),
                    )
                })?;
            let event_high_water = from_sql_integer(event_high_water, "event high-water mark")?;
            if event_high_water != expected_event_high_water {
                return Err(KernelError::Corrupt(
                    "semantic history changed during unknown-effect abandonment".to_owned(),
                ));
            }
            require_unknown_batch_unchanged(
                &transaction,
                session_id,
                operation_id,
                expected_transition,
            )?;

            append_events(&transaction, session_id, operation_id, &abandonment.events)?;
            let outcome = abandoned_outcome();
            let changed = transaction
                .execute(
                    "UPDATE operations
                     SET phase = 'failed', checkpoint_json = ?4,
                         current_effect_batch_id = NULL, input_effect_batch_id = NULL,
                         outcome_json = ?5, transition_version = transition_version + 1
                     WHERE session_id = ?1 AND operation_id = ?2
                       AND phase = 'outcome_unknown' AND transition_version = ?3",
                    params![
                        session_id.to_string(),
                        operation_id.to_string(),
                        expected_transition,
                        serde_json::to_string(&abandonment.checkpoint).map_err(json_error)?,
                        serde_json::to_string(&outcome).map_err(json_error)?,
                    ],
                )
                .map_err(sqlite_error)?;
            if changed != 1 {
                return Err(KernelError::Corrupt(
                    "unknown-effect abandonment compare-and-set failed".to_owned(),
                ));
            }
            let changed = transaction
                .execute(
                    "UPDATE sessions SET active_operation_id = NULL
                     WHERE session_id = ?1 AND active_operation_id = ?2",
                    params![session_id.to_string(), operation_id.to_string()],
                )
                .map_err(sqlite_error)?;
            if changed != 1 {
                return Err(KernelError::Corrupt(
                    "abandoned operation did not own its session".to_owned(),
                ));
            }
            transaction.commit().map_err(sqlite_error)?;
            Ok(outcome)
        })
    }
}

fn load_pending_abandonment(
    transaction: &rusqlite::Transaction<'_>,
    agent_id: AgentId,
    session_id: SessionId,
    operation_id: OperationId,
    active_operation_id: Option<&str>,
    stored: StoredOperation,
    runtime: &Runtime,
) -> Result<UnknownEffectState, KernelError> {
    if active_operation_id.map(parse_operation_id).transpose()? != Some(operation_id) {
        return Err(KernelError::Corrupt(
            "unknown-effect operation is not the session's active operation".to_owned(),
        ));
    }
    if stored.input_effect_batch_id.is_some() || stored.outcome.is_some() {
        return Err(KernelError::Corrupt(
            "unknown-effect operation contains settled input or a terminal outcome".to_owned(),
        ));
    }
    let manifest = stored.manifest.ok_or_else(|| {
        KernelError::Corrupt("unknown-effect operation has no manifest".to_owned())
    })?;
    require_runtime(&manifest, runtime)?;
    let checkpoint = stored.checkpoint.ok_or_else(|| {
        KernelError::Corrupt("unknown-effect operation has no checkpoint".to_owned())
    })?;
    let batch_id = stored.current_effect_batch_id.ok_or_else(|| {
        KernelError::Corrupt("unknown-effect operation has no current effect batch".to_owned())
    })?;
    let effect_batch =
        load_effect_batch_facts(transaction, operation_id, batch_id, Some(&manifest))?;
    validate_unknown_batch_facts(
        &effect_batch,
        "unknown operation and effect batch states disagree",
    )?;
    let scope = runtime.plugin.event_scope(Some(&checkpoint));
    let page = load_scoped_event_page(transaction, session_id, operation_id, scope)?;
    Ok(UnknownEffectState::Pending(Box::new(PendingAbandonment {
        input: UnknownEffectInput {
            agent_id,
            session_id,
            operation_id,
            command: stored.command,
            events: page.events,
            checkpoint,
            effect_batch,
        },
        manifest,
        transition_version: stored.transition_version,
        event_high_water: page.next_cursor.next_sequence(),
    })))
}

fn load_prior_abandonment(
    transaction: &rusqlite::Transaction<'_>,
    session_id: SessionId,
    operation_id: OperationId,
    active_operation_id: Option<&str>,
    stored: StoredOperation,
    runtime: &Runtime,
) -> Result<UnknownEffectState, KernelError> {
    let mut statement = transaction
        .prepare(
            "SELECT b.batch_id
             FROM effect_batches AS b
             WHERE b.operation_id = ?1
               AND EXISTS (
                   SELECT 1 FROM effects AS e
                   WHERE e.batch_id = b.batch_id
                     AND e.status = 'outcome_unknown'
               )
               AND NOT EXISTS (
                   SELECT 1 FROM resolved_unknown_batches AS r
                   WHERE r.batch_id = b.batch_id
               )
             ORDER BY b.position",
        )
        .map_err(sqlite_error)?;
    let unknown_batches = statement
        .query_map([operation_id.to_string()], |row| row.get::<_, String>(0))
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)?;
    let batch_id = match unknown_batches.as_slice() {
        [] => return Err(KernelError::NoUnknownEffect(operation_id)),
        [batch_id] => parse_effect_batch_id(batch_id)?,
        _ => {
            return Err(KernelError::Corrupt(
                "abandoned operation has more than one unknown effect batch".to_owned(),
            ));
        }
    };
    if active_operation_id.map(parse_operation_id).transpose()? == Some(operation_id)
        || stored.current_effect_batch_id.is_some()
        || stored.input_effect_batch_id.is_some()
    {
        return Err(KernelError::Corrupt(
            "abandoned operation still owns active execution state".to_owned(),
        ));
    }
    let manifest = stored.manifest.ok_or_else(|| {
        KernelError::Corrupt("unknown-effect operation has no manifest".to_owned())
    })?;
    let facts = load_effect_batch_facts(transaction, operation_id, batch_id, Some(&manifest))?;
    validate_unknown_batch_facts(
        &facts,
        "abandoned unknown effect batch has invalid child state",
    )?;
    stored.checkpoint.ok_or_else(|| {
        KernelError::Corrupt("unknown-effect operation has no checkpoint".to_owned())
    })?;
    let outcome = stored
        .outcome
        .ok_or_else(|| KernelError::Corrupt("abandoned operation has no outcome".to_owned()))?;
    // The stored reason is display prose rather than durable identity: a retry
    // validates the abandonment's shape and returns the stored outcome
    // unchanged, so a row written before a wording change stays idempotent.
    if !matches!(outcome, OperationOutcome::Failed { .. }) {
        return Err(KernelError::Corrupt(
            "unknown effect was released without the abandonment outcome".to_owned(),
        ));
    }
    require_runtime(&manifest, runtime)?;
    verify_session_events_gapless(transaction, session_id)?;
    Ok(UnknownEffectState::AlreadyAbandoned { outcome })
}

fn require_runtime(manifest: &RuntimeManifest, runtime: &Runtime) -> Result<(), KernelError> {
    if manifest == runtime.manifest() {
        Ok(())
    } else {
        Err(KernelError::RuntimeMismatch)
    }
}

fn abandoned_outcome() -> OperationOutcome {
    OperationOutcome::Failed {
        reason: ABANDONED_REASON.to_owned(),
    }
}
