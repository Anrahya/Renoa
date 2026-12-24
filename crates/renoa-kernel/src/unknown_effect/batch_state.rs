use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::{
    EffectBatchFacts, EffectBatchId, EffectFact, KernelError, OperationId, SessionId,
    effect_store::parse_effect_batch_id, schema::sqlite_error,
};

pub(crate) const RESOLVED_UNKNOWN_BATCHES: &str = "CREATE TABLE resolved_unknown_batches (
        batch_id TEXT PRIMARY KEY NOT NULL REFERENCES effect_batches(batch_id)
     ) STRICT;";

pub(crate) fn require_resolved_table_installed(connection: &Connection) -> Result<(), KernelError> {
    let installed: i64 = connection
        .query_row(
            "SELECT count(*) FROM sqlite_master
             WHERE type = 'table' AND name = 'resolved_unknown_batches'",
            [],
            |row| row.get(0),
        )
        .map_err(sqlite_error)?;
    if installed == 1 {
        Ok(())
    } else {
        Err(KernelError::Corrupt(
            "the resolved_unknown_batches table is not installed".to_owned(),
        ))
    }
}

pub(crate) fn record_resolved_unknown_batch(
    transaction: &Transaction<'_>,
    batch_id: EffectBatchId,
) -> Result<(), KernelError> {
    let changed = transaction
        .execute(
            "INSERT INTO resolved_unknown_batches (batch_id) VALUES (?1)",
            [batch_id.to_string()],
        )
        .map_err(sqlite_error)?;
    if changed != 1 {
        return Err(KernelError::Corrupt(
            "resolved unknown effect batch could not be recorded".to_owned(),
        ));
    }
    Ok(())
}

pub(crate) fn require_unknown_batch_unchanged(
    connection: &Connection,
    session_id: SessionId,
    operation_id: OperationId,
    expected_transition: i64,
) -> Result<EffectBatchId, KernelError> {
    let batch_id = connection
        .query_row(
            "SELECT b.batch_id
             FROM operations AS o
             JOIN effect_batches AS b
               ON b.operation_id = o.operation_id
              AND b.batch_id = o.current_effect_batch_id
             WHERE o.session_id = ?1 AND o.operation_id = ?2
               AND o.phase = 'outcome_unknown' AND o.transition_version = ?3
               AND o.input_effect_batch_id IS NULL AND o.outcome_json IS NULL
               AND EXISTS (
                   SELECT 1 FROM effects AS unknown_effect
                   WHERE unknown_effect.batch_id = b.batch_id
                     AND unknown_effect.status = 'outcome_unknown'
                     AND unknown_effect.outcome_json IS NULL
               )
               AND NOT EXISTS (
                   SELECT 1 FROM effects AS unfinished_effect
                   WHERE unfinished_effect.batch_id = b.batch_id
                     AND unfinished_effect.status NOT IN ('settled', 'outcome_unknown')
               )",
            params![
                session_id.to_string(),
                operation_id.to_string(),
                expected_transition,
            ],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(sqlite_error)?;
    match batch_id {
        Some(id) => parse_effect_batch_id(&id),
        None => Err(KernelError::Corrupt(
            "unknown effect batch state is invalid or changed".to_owned(),
        )),
    }
}

pub(crate) fn validate_unknown_batch_facts(
    batch: &EffectBatchFacts,
    message: &str,
) -> Result<(), KernelError> {
    if !batch
        .effects
        .iter()
        .any(|effect| matches!(effect, EffectFact::OutcomeUnknown(_)))
        || !batch.effects.iter().all(|effect| {
            matches!(
                effect,
                EffectFact::Settled(_) | EffectFact::OutcomeUnknown(_)
            )
        })
    {
        return Err(KernelError::Corrupt(message.to_owned()));
    }
    Ok(())
}
