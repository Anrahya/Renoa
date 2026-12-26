use crate::{
    AgentId, CancellationId, Checkpoint, Command, EffectBatchFacts, Kernel, KernelError,
    LoopPlugin, NewEvent, OperationId, OperationOutcome, RuntimeManifest, SemanticEvent, SessionId,
    admission::{from_sql_integer, parse_agent_id, parse_operation_id},
    decision_store::append_events,
    effect_store::close_dispatched_batch_for_cancellation,
    effect_supervision::signal_running_operation,
    events::{load_scoped_event_page, validate_new_events},
    operation_phase::OperationPhase,
    operation_store::load_operation,
    runtime::require_compatible_checkpoint,
    schema::{json_error, sqlite_error},
};
use rusqlite::{OptionalExtension, TransactionBehavior, params};

mod store;

use store::load_cancellation_effect_batch;

/// Owned durable input for loop-defined cancellation closure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancellationInput {
    pub agent_id: AgentId,
    pub session_id: SessionId,
    pub operation_id: OperationId,
    pub command: Command,
    pub events: Vec<SemanticEvent>,
    pub checkpoint: Option<Checkpoint>,
    pub effect_batch: Option<EffectBatchFacts>,
}

/// The loop-owned state and semantic events that close cancellation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancellationTransition {
    pub checkpoint: Checkpoint,
    pub events: Vec<NewEvent>,
}

struct PendingCancellation {
    input: CancellationInput,
    manifest: RuntimeManifest,
    transition_version: i64,
    event_high_water: u64,
}

impl Kernel {
    /// Durably requests cancellation of one exact queued or active operation.
    ///
    /// The request is committed before a process-local signal is delivered.
    /// Repeating the same identity and target is idempotent, including after
    /// cancellation has settled. Queued cancellation is closed by the bound
    /// runtime on activation, before deciding or dispatching an effect.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::CancellationConflict`] when the identity is bound
    /// to another target, or [`KernelError::OperationNotCancellable`] when the
    /// supplied operation is neither queued nor the session's cancellable active operation.
    pub fn request_cancellation(
        &self,
        session_id: SessionId,
        operation_id: OperationId,
        cancellation_id: CancellationId,
    ) -> Result<(), KernelError> {
        let should_signal = self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            let session_key = session_id.to_string();
            let operation_key = operation_id.to_string();
            if let Some((stored_session, stored_operation)) = transaction
                .query_row(
                    "SELECT session_id, operation_id FROM cancellation_requests
                     WHERE cancellation_id = ?1",
                    [cancellation_id.to_string()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()
                .map_err(sqlite_error)?
            {
                if stored_session != session_key || stored_operation != operation_key {
                    return Err(KernelError::CancellationConflict {
                        cancellation_id,
                        operation_id: parse_operation_id(&stored_operation)?,
                    });
                }
                let should_signal = transaction
                    .query_row(
                        "SELECT COALESCE(active_operation_id = ?2, FALSE)
                         FROM sessions WHERE session_id = ?1",
                        params![session_key, operation_key],
                        |row| row.get::<_, bool>(0),
                    )
                    .map_err(|error| match error {
                        rusqlite::Error::QueryReturnedNoRows => {
                            KernelError::SessionNotFound(session_id)
                        }
                        other => sqlite_error(other),
                    })?;
                transaction.commit().map_err(sqlite_error)?;
                return Ok(should_signal);
            }

            let active_phase = transaction
                .query_row(
                    "SELECT o.phase, s.active_operation_id
                     FROM operations AS o
                     JOIN sessions AS s ON s.session_id = o.session_id
                     WHERE o.session_id = ?1 AND o.operation_id = ?2",
                    params![session_key, operation_key],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                )
                .optional()
                .map_err(sqlite_error)?;
            let Some((phase, active_operation)) = active_phase else {
                return Err(KernelError::OperationNotCancellable(operation_id));
            };
            let phase = OperationPhase::from_database(&phase)?;
            if phase != OperationPhase::Queued
                && (active_operation.as_deref() != Some(operation_key.as_str())
                    || !phase.is_cancellable())
            {
                return Err(KernelError::OperationNotCancellable(operation_id));
            }
            transaction
                .execute(
                    "INSERT INTO cancellation_requests (
                        cancellation_id, session_id, operation_id
                     ) VALUES (?1, ?2, ?3)",
                    params![cancellation_id.to_string(), session_key, operation_key],
                )
                .map_err(sqlite_error)?;
            transaction.commit().map_err(sqlite_error)?;
            Ok(true)
        })?;
        if should_signal {
            signal_running_operation(&self.running_sessions, session_id, operation_id)?;
        }
        Ok(())
    }

    pub(crate) fn close_requested_cancellation(
        &self,
        session_id: SessionId,
        operation_id: OperationId,
        plugin: &dyn LoopPlugin,
        manifest: &RuntimeManifest,
    ) -> Result<Option<OperationOutcome>, KernelError> {
        let Some(pending) =
            self.load_requested_cancellation(session_id, operation_id, plugin, manifest)?
        else {
            return Ok(None);
        };
        let transition = plugin
            .cancel_operation(pending.input)
            .map_err(KernelError::Loop)?;
        require_compatible_checkpoint(&pending.manifest, Some(&transition.checkpoint))?;
        validate_new_events(&transition.events)?;
        self.commit_cancellation(
            session_id,
            operation_id,
            pending.transition_version,
            pending.event_high_water,
            &transition,
        )?;
        #[cfg(test)]
        self.crash_if(crate::CrashPoint::CancellationCommitted);
        Ok(Some(OperationOutcome::Cancelled))
    }

    fn load_requested_cancellation(
        &self,
        session_id: SessionId,
        operation_id: OperationId,
        plugin: &dyn LoopPlugin,
        expected_manifest: &RuntimeManifest,
    ) -> Result<Option<PendingCancellation>, KernelError> {
        self.database.with_connection(|connection| {
            // Fast indexed read before upgrading to `BEGIN IMMEDIATE`: avoids
            // acquiring a SQLite write lock on every normal drive loop iteration.
            if !cancellation_requested(connection, session_id, operation_id)? {
                return Ok(None);
            }
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            if !cancellation_requested(&transaction, session_id, operation_id)? {
                transaction.commit().map_err(sqlite_error)?;
                return Ok(None);
            }
            let (agent_id, active_operation) = transaction
                .query_row(
                    "SELECT agent_id, active_operation_id FROM sessions
                     WHERE session_id = ?1",
                    [session_id.to_string()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                )
                .optional()
                .map_err(sqlite_error)?
                .ok_or(KernelError::SessionNotFound(session_id))?;
            let operation_key = operation_id.to_string();
            if active_operation.as_deref() != Some(operation_key.as_str()) {
                return Err(KernelError::Corrupt(
                    "cancelled operation no longer owns its session".to_owned(),
                ));
            }
            let mut stored = load_operation(&transaction, session_id, operation_id)?
                .ok_or_else(|| KernelError::Corrupt("cancelled operation is missing".to_owned()))?;
            let mut phase = stored.phase;
            if !phase.is_cancellable() || stored.outcome.is_some() {
                return Err(KernelError::Corrupt(
                    "cancellation request targets a non-cancellable operation".to_owned(),
                ));
            }
            let manifest = stored.manifest.ok_or_else(|| {
                KernelError::Corrupt("cancelled operation has no manifest".to_owned())
            })?;
            if &manifest != expected_manifest {
                return Err(KernelError::RuntimeMismatch);
            }
            if phase == OperationPhase::EffectDispatched {
                let batch_id = stored.current_effect_batch_id.ok_or_else(|| {
                    KernelError::Corrupt(
                        "dispatched operation has no current effect batch".to_owned(),
                    )
                })?;
                phase = close_dispatched_batch_for_cancellation(
                    &transaction,
                    operation_id,
                    batch_id,
                    stored.transition_version,
                )?;
                stored.transition_version =
                    stored.transition_version.checked_add(1).ok_or_else(|| {
                        KernelError::Corrupt("transition version overflowed".to_owned())
                    })?;
                match phase {
                    OperationPhase::NeedDecision => {
                        stored.current_effect_batch_id = None;
                        stored.input_effect_batch_id = Some(batch_id);
                    }
                    OperationPhase::OutcomeUnknown => {}
                    _ => unreachable!("batch cancellation closure returns a terminal batch phase"),
                }
            }
            let effect_batch = load_cancellation_effect_batch(
                &transaction,
                operation_id,
                phase,
                stored.current_effect_batch_id,
                stored.input_effect_batch_id,
                &manifest,
            )?;
            let scope = plugin.event_scope(stored.checkpoint.as_ref());
            let page = load_scoped_event_page(&transaction, session_id, operation_id, scope)?;
            let pending = PendingCancellation {
                input: CancellationInput {
                    agent_id: parse_agent_id(&agent_id)?,
                    session_id,
                    operation_id,
                    command: stored.command,
                    events: page.events,
                    checkpoint: stored.checkpoint,
                    effect_batch,
                },
                manifest,
                transition_version: stored.transition_version,
                event_high_water: page.next_cursor.next_sequence(),
            };
            transaction.commit().map_err(sqlite_error)?;
            Ok(Some(pending))
        })
    }

    fn commit_cancellation(
        &self,
        session_id: SessionId,
        operation_id: OperationId,
        expected_transition: i64,
        expected_event_high_water: u64,
        transition: &CancellationTransition,
    ) -> Result<(), KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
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
                    KernelError::Corrupt("cancelled operation lost ownership".to_owned())
                })?;
            if from_sql_integer(event_high_water, "event high-water mark")?
                != expected_event_high_water
            {
                return Err(KernelError::Corrupt(
                    "semantic history changed during cancellation".to_owned(),
                ));
            }
            if !cancellation_requested(&transaction, session_id, operation_id)? {
                return Err(KernelError::Corrupt(
                    "cancellation request disappeared before settlement".to_owned(),
                ));
            }
            let phase = transaction
                .query_row(
                    "SELECT phase FROM operations
                     WHERE session_id = ?1 AND operation_id = ?2
                       AND transition_version = ?3 AND outcome_json IS NULL",
                    params![
                        session_id.to_string(),
                        operation_id.to_string(),
                        expected_transition,
                    ],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(sqlite_error)?
                .ok_or_else(|| KernelError::Corrupt("cancelled operation changed".to_owned()))?;
            if !OperationPhase::from_database(&phase)?.is_cancellable() {
                return Err(KernelError::Corrupt(
                    "cancelled operation reached a terminal phase".to_owned(),
                ));
            }
            append_events(&transaction, session_id, operation_id, &transition.events)?;
            let outcome = OperationOutcome::Cancelled;
            let changed = transaction
                .execute(
                    "UPDATE operations
                     SET phase = 'cancelled', checkpoint_json = ?4,
                         current_effect_batch_id = NULL, input_effect_batch_id = NULL,
                         outcome_json = ?5, transition_version = transition_version + 1
                     WHERE session_id = ?1 AND operation_id = ?2
                       AND transition_version = ?3 AND phase = ?6",
                    params![
                        session_id.to_string(),
                        operation_id.to_string(),
                        expected_transition,
                        serde_json::to_string(&transition.checkpoint).map_err(json_error)?,
                        serde_json::to_string(&outcome).map_err(json_error)?,
                        phase,
                    ],
                )
                .map_err(sqlite_error)?;
            if changed != 1 {
                return Err(KernelError::Corrupt(
                    "cancellation compare-and-set failed".to_owned(),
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
                    "cancelled operation did not own its session".to_owned(),
                ));
            }
            transaction.commit().map_err(sqlite_error)
        })
    }
}

pub(crate) fn cancellation_requested(
    connection: &rusqlite::Connection,
    session_id: SessionId,
    operation_id: OperationId,
) -> Result<bool, KernelError> {
    connection
        .prepare_cached(
            "SELECT EXISTS(
                SELECT 1 FROM cancellation_requests
                WHERE session_id = ?1 AND operation_id = ?2
             )",
        )
        .map_err(sqlite_error)?
        .query_row(
            params![session_id.to_string(), operation_id.to_string()],
            |row| row.get(0),
        )
        .map_err(sqlite_error)
}
