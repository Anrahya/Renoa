use std::collections::HashMap;

use rusqlite::{OptionalExtension, params};

use crate::{
    EffectBatchFacts, EffectBatchId, EffectBatchSnapshot, EffectFact, EffectOutcome,
    EffectSnapshot, EffectStatus, KernelError, OperationId, RuntimeManifest, SessionId,
    SettledEffect, SettledEffectBatch, UnsettledEffect,
    admission::{from_sql_integer, parse_operation_id},
    schema::{json_error, sqlite_error},
};

use super::{parse_effect_batch_id, parse_effect_id, parse_recovery, parse_status};

/// Loads every effect batch and child effect for `session_id` in one flat
/// session-scoped query, validating gapless batch/child positions and rejecting
/// childless batches.
pub(crate) fn load_session_effect_batches(
    connection: &rusqlite::Connection,
    session_id: SessionId,
) -> Result<HashMap<OperationId, Vec<EffectBatchSnapshot>>, KernelError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT b.operation_id, b.batch_id, b.position,
                    e.effect_id, e.position, e.binding, e.binding_revision,
                    e.recovery, e.request_json, e.status, e.dispatch_count, e.outcome_json
             FROM effect_batches AS b
             JOIN operations AS o ON o.operation_id = b.operation_id
             LEFT JOIN effects AS e ON e.batch_id = b.batch_id
             WHERE o.session_id = ?1
             ORDER BY o.position, b.position, e.position",
        )
        .map_err(sqlite_error)?;
    let rows = statement
        .query_map([session_id.to_string()], |row| {
            Ok(JoinedEffectRow {
                operation_id: row.get(0)?,
                batch_id: row.get(1)?,
                batch_position: row.get(2)?,
                effect_id: row.get(3)?,
                effect_position: row.get(4)?,
                binding: row.get(5)?,
                binding_revision: row.get(6)?,
                recovery: row.get(7)?,
                request_json: row.get(8)?,
                status: row.get(9)?,
                dispatch_count: row.get(10)?,
                outcome_json: row.get(11)?,
            })
        })
        .map_err(sqlite_error)?;

    let mut by_operation: HashMap<OperationId, Vec<EffectBatchSnapshot>> = HashMap::new();
    for row in rows {
        let row = row.map_err(sqlite_error)?;
        let operation_id = parse_operation_id(&row.operation_id)?;
        let batch_id = parse_effect_batch_id(&row.batch_id)?;
        let batch_pos = from_sql_integer(row.batch_position, "effect batch position")?;
        let batches = by_operation.entry(operation_id).or_default();
        if batches
            .last()
            .is_none_or(|current| current.batch_id != batch_id)
        {
            if usize::try_from(batch_pos).ok() != Some(batches.len()) {
                return Err(KernelError::Corrupt(
                    "effect batch positions are not gapless".to_owned(),
                ));
            }
            batches.push(EffectBatchSnapshot {
                batch_id,
                position: batch_pos,
                effects: Vec::new(),
            });
        }
        let Some(batch) = batches.last_mut() else {
            return Err(KernelError::Corrupt(
                "effect batch missing during projection".to_owned(),
            ));
        };
        let expected_effect_pos = u64::try_from(batch.effects.len())
            .map_err(|_| KernelError::Corrupt("effect batch child count overflow".to_owned()))?;
        batch
            .effects
            .push(decode_joined_effect_snapshot(row, expected_effect_pos)?);
    }
    Ok(by_operation)
}

struct JoinedEffectRow {
    operation_id: String,
    batch_id: String,
    batch_position: i64,
    effect_id: Option<String>,
    effect_position: Option<i64>,
    binding: Option<String>,
    binding_revision: Option<String>,
    recovery: Option<String>,
    request_json: Option<String>,
    status: Option<String>,
    dispatch_count: Option<i64>,
    outcome_json: Option<String>,
}

fn decode_joined_effect_snapshot(
    row: JoinedEffectRow,
    expected_position: u64,
) -> Result<EffectSnapshot, KernelError> {
    let Some(effect_id_raw) = row.effect_id else {
        return Err(KernelError::Corrupt(
            "effect batch contains no children".to_owned(),
        ));
    };
    let effect_pos = from_sql_integer(
        row.effect_position
            .ok_or_else(|| KernelError::Corrupt("effect position missing".into()))?,
        "effect position",
    )?;
    if effect_pos != expected_position {
        return Err(KernelError::Corrupt(
            "effect batch child positions are not gapless".to_owned(),
        ));
    }
    Ok(EffectSnapshot {
        effect_id: parse_effect_id(&effect_id_raw)?,
        position: effect_pos,
        binding: row
            .binding
            .ok_or_else(|| KernelError::Corrupt("effect binding missing".into()))?,
        binding_revision: row
            .binding_revision
            .ok_or_else(|| KernelError::Corrupt("effect revision missing".into()))?,
        recovery: parse_recovery(
            &row.recovery
                .ok_or_else(|| KernelError::Corrupt("effect recovery missing".into()))?,
        )?,
        request: row
            .request_json
            .map(|value| serde_json::from_str(&value).map_err(json_error))
            .transpose()?,
        status: parse_status(
            &row.status
                .ok_or_else(|| KernelError::Corrupt("effect status missing".into()))?,
        )?,
        dispatch_count: from_sql_integer(
            row.dispatch_count
                .ok_or_else(|| KernelError::Corrupt("effect dispatch count missing".into()))?,
            "effect dispatch count",
        )?,
        outcome: row
            .outcome_json
            .map(|value| serde_json::from_str(&value).map_err(json_error))
            .transpose()?,
    })
}

pub(crate) fn load_settled_effect_batch(
    connection: &rusqlite::Connection,
    operation_id: OperationId,
    batch_id: EffectBatchId,
) -> Result<SettledEffectBatch, KernelError> {
    let facts = load_effect_batch_facts(connection, operation_id, batch_id, None)?;
    let mut effects = Vec::with_capacity(facts.effects.len());
    for fact in facts.effects {
        match fact {
            EffectFact::Settled(effect) => effects.push(effect),
            EffectFact::NotDispatched(_) | EffectFact::OutcomeUnknown(_) => {
                return Err(KernelError::Corrupt(
                    "settled input batch contains an unsettled child".to_owned(),
                ));
            }
        }
    }
    Ok(SettledEffectBatch { batch_id, effects })
}

pub(crate) fn load_effect_batch_facts(
    connection: &rusqlite::Connection,
    operation_id: OperationId,
    batch_id: EffectBatchId,
    manifest: Option<&RuntimeManifest>,
) -> Result<EffectBatchFacts, KernelError> {
    let owned = connection
        .query_row(
            "SELECT 1 FROM effect_batches WHERE batch_id = ?1 AND operation_id = ?2",
            params![batch_id.to_string(), operation_id.to_string()],
            |_| Ok(()),
        )
        .optional()
        .map_err(sqlite_error)?
        .is_some();
    if !owned {
        return Err(KernelError::Corrupt(
            "effect batch does not belong to the operation".to_owned(),
        ));
    }
    let mut statement = connection
        .prepare(
            "SELECT effect_id, position, binding, binding_revision, request_json,
                    status, outcome_json
             FROM effects WHERE batch_id = ?1 ORDER BY position",
        )
        .map_err(sqlite_error)?;
    let rows = statement
        .query_map([batch_id.to_string()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
            ))
        })
        .map_err(sqlite_error)?;
    let mut effects = Vec::new();
    for (expected_position, row) in rows.enumerate() {
        let (effect_id, position, binding, revision, request, status, outcome) =
            row.map_err(sqlite_error)?;
        if from_sql_integer(position, "effect position")? != expected_position as u64 {
            return Err(KernelError::Corrupt(
                "effect batch child positions are not gapless".to_owned(),
            ));
        }
        if let Some(manifest) = manifest
            && manifest.effect_bindings.get(&binding) != Some(&revision)
        {
            return Err(KernelError::Corrupt(
                "effect batch child differs from the frozen manifest".to_owned(),
            ));
        }
        let effect_id = parse_effect_id(&effect_id)?;
        // Only a fully settled batch of an operation with an outcome releases
        // its requests and outcomes, and nothing loads that batch's facts again.
        let request = request.ok_or_else(|| {
            KernelError::Corrupt("effect batch child request was released".to_owned())
        })?;
        let request: serde_json::Value = serde_json::from_str(&request).map_err(json_error)?;
        let unsettled = || UnsettledEffect {
            effect_id,
            binding: binding.clone(),
            binding_revision: revision.clone(),
            request: request.clone(),
        };
        let fact = match (parse_status(&status)?, outcome) {
            (EffectStatus::IntentCommitted, None) => EffectFact::NotDispatched(unsettled()),
            (EffectStatus::DispatchStarted | EffectStatus::OutcomeUnknown, None) => {
                EffectFact::OutcomeUnknown(unsettled())
            }
            (EffectStatus::Settled, Some(outcome)) => EffectFact::Settled(SettledEffect {
                effect_id,
                binding,
                binding_revision: revision,
                request,
                outcome: serde_json::from_str::<EffectOutcome>(&outcome).map_err(json_error)?,
            }),
            (EffectStatus::Settled, None) => {
                return Err(KernelError::Corrupt(
                    "settled effect has no outcome".to_owned(),
                ));
            }
            (_, Some(_)) => {
                return Err(KernelError::Corrupt(
                    "unsettled effect contains an outcome".to_owned(),
                ));
            }
        };
        effects.push(fact);
    }
    if effects.is_empty() {
        return Err(KernelError::Corrupt(
            "effect batch contains no children".to_owned(),
        ));
    }
    Ok(EffectBatchFacts { batch_id, effects })
}
