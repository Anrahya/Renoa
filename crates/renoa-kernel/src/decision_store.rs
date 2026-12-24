use rusqlite::{Transaction, TransactionBehavior, params};

use crate::{
    EventId, Kernel, KernelError, LoopDecision, OperationId, OperationOutcome, SessionId,
    cancellation::cancellation_requested,
    events::validate_new_events,
    operation_phase::OperationPhase,
    schema::{json_error, sqlite_error},
    steering::accept_steers,
};

pub(crate) enum CommittedDecision {
    Continue,
    Finished(OperationOutcome),
    CancellationPending,
}

impl Kernel {
    pub(crate) fn commit_decision(
        &self,
        session_id: SessionId,
        operation_id: OperationId,
        expected_phase: OperationPhase,
        expected_transition: i64,
        decision: LoopDecision,
    ) -> Result<CommittedDecision, KernelError> {
        if !matches!(
            expected_phase,
            OperationPhase::NeedDecision | OperationPhase::OutcomeUnknown
        ) {
            return Err(KernelError::Corrupt(format!(
                "cannot commit loop decision from phase `{}`",
                expected_phase.as_str()
            )));
        }
        if expected_phase == OperationPhase::OutcomeUnknown
            && matches!(decision, LoopDecision::AcceptSteers { .. })
        {
            return Err(KernelError::InvalidDecision(
                "cannot accept steers while resolving an unknown effect".to_owned(),
            ));
        }
        let DecisionParts {
            checkpoint,
            events,
            phase,
            outcome,
            steers,
        } = decision_parts(decision)?;
        validate_new_events(&events)?;
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            if cancellation_requested(&transaction, session_id, operation_id)? {
                transaction.commit().map_err(sqlite_error)?;
                return Ok(CommittedDecision::CancellationPending);
            }
            if expected_phase == OperationPhase::OutcomeUnknown {
                let unknown_batch = crate::unknown_effect::require_unknown_batch_unchanged(
                    &transaction,
                    session_id,
                    operation_id,
                    expected_transition,
                )?;
                crate::unknown_effect::record_resolved_unknown_batch(&transaction, unknown_batch)?;
            }
            if !steers.is_empty() {
                accept_steers(&transaction, session_id, operation_id, &steers)?;
            }
            append_events(&transaction, session_id, operation_id, &events)?;
            let checkpoint_json = serde_json::to_string(&checkpoint).map_err(json_error)?;
            let outcome_json = outcome
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(json_error)?;
            let changed = transaction
                .execute(
                    "UPDATE operations
                     SET phase = ?3, checkpoint_json = ?4, outcome_json = ?5,
                         current_effect_batch_id = NULL, input_effect_batch_id = NULL,
                         transition_version = transition_version + 1
                     WHERE operation_id = ?1 AND phase = ?6
                         AND transition_version = ?2",
                    params![
                        operation_id.to_string(),
                        expected_transition,
                        phase.as_str(),
                        checkpoint_json,
                        outcome_json,
                        expected_phase.as_str(),
                    ],
                )
                .map_err(sqlite_error)?;
            if changed != 1 {
                return Err(KernelError::Corrupt(
                    "loop decision compare-and-set failed".to_owned(),
                ));
            }
            if outcome.is_some() {
                let changed = transaction
                    .execute(
                        "UPDATE sessions SET active_operation_id = NULL
                         WHERE session_id = ?1 AND active_operation_id = ?2",
                        params![session_id.to_string(), operation_id.to_string()],
                    )
                    .map_err(sqlite_error)?;
                if changed != 1 {
                    return Err(KernelError::Corrupt(
                        "terminal operation did not own its session".to_owned(),
                    ));
                }
            }
            transaction.commit().map_err(sqlite_error)?;
            Ok(match outcome {
                Some(outcome) => CommittedDecision::Finished(outcome),
                None => CommittedDecision::Continue,
            })
        })
    }
}

struct DecisionParts {
    checkpoint: crate::Checkpoint,
    events: Vec<crate::NewEvent>,
    phase: OperationPhase,
    outcome: Option<OperationOutcome>,
    steers: Vec<crate::CommandId>,
}

/// What committing `decision` writes. An effect batch commits elsewhere.
fn decision_parts(decision: LoopDecision) -> Result<DecisionParts, KernelError> {
    let mut steers = Vec::new();
    let (checkpoint, events, phase, outcome) = match decision {
        LoopDecision::AppendEventsAndContinue { checkpoint, events } => {
            if events.is_empty() {
                return Err(KernelError::InvalidDecision(
                    "append-and-continue requires at least one event".to_owned(),
                ));
            }
            (checkpoint, events, OperationPhase::NeedDecision, None)
        }
        LoopDecision::AcceptSteers {
            checkpoint,
            events,
            steers: accepted,
        } => {
            if events.is_empty() {
                return Err(KernelError::InvalidDecision(
                    "accepting steers requires the events that carry them".to_owned(),
                ));
            }
            steers = accepted;
            (checkpoint, events, OperationPhase::NeedDecision, None)
        }
        LoopDecision::WaitForInput { checkpoint, events } => (
            checkpoint,
            events,
            OperationPhase::Waiting,
            Some(OperationOutcome::WaitingForInput),
        ),
        LoopDecision::Complete { checkpoint, events } => (
            checkpoint,
            events,
            OperationPhase::Completed,
            Some(OperationOutcome::Completed),
        ),
        LoopDecision::Fail {
            checkpoint,
            events,
            reason,
        } => (
            checkpoint,
            events,
            OperationPhase::Failed,
            Some(OperationOutcome::Failed { reason }),
        ),
        LoopDecision::InvokeEffects { .. } => {
            return Err(KernelError::InvalidDecision(
                "effect batches must be committed through the effect store".to_owned(),
            ));
        }
    };
    Ok(DecisionParts {
        checkpoint,
        events,
        phase,
        outcome,
        steers,
    })
}

pub(crate) fn append_events(
    transaction: &Transaction<'_>,
    session_id: SessionId,
    operation_id: OperationId,
    events: &[crate::NewEvent],
) -> Result<(), KernelError> {
    let first_sequence = transaction
        .query_row(
            "SELECT next_event_sequence FROM sessions WHERE session_id = ?1",
            [session_id.to_string()],
            |row| row.get::<_, i64>(0),
        )
        .map_err(sqlite_error)?;
    for (offset, event) in events.iter().enumerate() {
        let offset = i64::try_from(offset)
            .map_err(|error| KernelError::Corrupt(format!("event offset exceeds i64: {error}")))?;
        let sequence = first_sequence
            .checked_add(offset)
            .ok_or_else(|| KernelError::Corrupt("event sequence overflowed".to_owned()))?;
        transaction
            .execute(
                "INSERT INTO semantic_events (
                    event_id, session_id, operation_id, sequence, kind, payload_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    EventId::new().to_string(),
                    session_id.to_string(),
                    operation_id.to_string(),
                    sequence,
                    &event.kind,
                    serde_json::to_string(&event.payload).map_err(json_error)?,
                ],
            )
            .map_err(sqlite_error)?;
    }
    let count = i64::try_from(events.len())
        .map_err(|error| KernelError::Corrupt(format!("event count exceeds i64: {error}")))?;
    let changed = transaction
        .execute(
            "UPDATE sessions SET next_event_sequence = next_event_sequence + ?2
             WHERE session_id = ?1 AND next_event_sequence = ?3",
            params![session_id.to_string(), count, first_sequence],
        )
        .map_err(sqlite_error)?;
    if changed != 1 {
        return Err(KernelError::Corrupt(
            "event cursor compare-and-set failed".to_owned(),
        ));
    }
    Ok(())
}
