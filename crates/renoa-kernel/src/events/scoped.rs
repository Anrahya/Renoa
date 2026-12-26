use std::ops::ControlFlow;

use rusqlite::{OptionalExtension, TransactionBehavior, params, params_from_iter};
use serde_json::Value;

use super::{
    EventCursor, EventPage, SemanticEvent, decode_event_row, load_event_page, load_event_page_from,
    read_event_row,
};
use crate::{
    CommandId, EventScope, Kernel, KernelError, OperationId, SessionId,
    admission::{from_sql_integer, parse_operation_id},
    schema::sqlite_error,
};

impl Kernel {
    /// Reads the semantic events emitted by `operation_id` in sequence order
    /// after verifying that `session_id`'s event journal is gapless.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::SessionNotFound`] for an unknown session, or a
    /// corruption or storage failure.
    pub fn operation_events(
        &self,
        session_id: SessionId,
        operation_id: OperationId,
    ) -> Result<Vec<SemanticEvent>, KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            verify_session_events_gapless(&transaction, session_id)?;
            let events = load_operation_events(&transaction, session_id, operation_id)?;
            transaction.commit().map_err(sqlite_error)?;
            Ok(events)
        })
    }

    /// Reads the semantic events emitted by the operation admitted under
    /// `command_id` in sequence order, returning an empty vector when
    /// `command_id` was never admitted.
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::SessionNotFound`] for an unknown session, or a
    /// corruption or storage failure.
    pub fn command_events(
        &self,
        session_id: SessionId,
        command_id: CommandId,
    ) -> Result<Vec<SemanticEvent>, KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            verify_session_events_gapless(&transaction, session_id)?;
            let operation_id = transaction
                .query_row(
                    "SELECT operation_id FROM operations
                     WHERE session_id = ?1 AND command_id = ?2",
                    params![session_id.to_string(), command_id.to_string()],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(sqlite_error)?
                .map(|value| parse_operation_id(&value))
                .transpose()?;
            let events = match operation_id {
                Some(operation_id) => {
                    load_operation_events(&transaction, session_id, operation_id)?
                }
                None => Vec::new(),
            };
            transaction.commit().map_err(sqlite_error)?;
            Ok(events)
        })
    }

    /// Visits semantic events of `session_id` newest-first, optionally filtered
    /// to `kinds` (empty visits all kinds), stopping as soon as `visit` returns
    /// [`ControlFlow::Break`].
    ///
    /// `visit` runs while this call holds the kernel's connection lock and read
    /// transaction; callbacks must not invoke methods on the same [`Kernel`].
    ///
    /// # Errors
    ///
    /// Returns [`KernelError::SessionNotFound`] for an unknown session, or a
    /// corruption or storage failure.
    pub fn visit_events_rev<B>(
        &self,
        session_id: SessionId,
        kinds: &[&str],
        mut visit: impl FnMut(SemanticEvent) -> ControlFlow<B>,
    ) -> Result<Option<B>, KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            verify_session_events_gapless(&transaction, session_id)?;
            let session_key = session_id.to_string();
            // `CROSS JOIN` fixes `semantic_events` as the outer loop; for multi-kind
            // filters `+e.kind IN (...)` suppresses `semantic_events_kind_sequence`
            // so SQLite streams backwards along `(session_id, sequence)` instead of
            // materializing into a temp B-tree for `ORDER BY`.
            let sql = match kinds.len() {
                0 => "SELECT e.event_id, e.operation_id, o.command_id,
                             e.sequence, e.kind, e.payload_json
                      FROM semantic_events AS e
                      CROSS JOIN operations AS o
                        ON o.session_id = e.session_id AND o.operation_id = e.operation_id
                      WHERE e.session_id = ?1
                      ORDER BY e.sequence DESC"
                    .to_owned(),
                1 => "SELECT e.event_id, e.operation_id, o.command_id,
                             e.sequence, e.kind, e.payload_json
                      FROM semantic_events AS e
                      CROSS JOIN operations AS o
                        ON o.session_id = e.session_id AND o.operation_id = e.operation_id
                      WHERE e.session_id = ?1 AND e.kind = ?2
                      ORDER BY e.sequence DESC"
                    .to_owned(),
                count => {
                    let placeholders = (0..count)
                        .map(|index| format!("?{}", index + 2))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!(
                        "SELECT e.event_id, e.operation_id, o.command_id,
                                e.sequence, e.kind, e.payload_json
                         FROM semantic_events AS e
                         CROSS JOIN operations AS o
                           ON o.session_id = e.session_id AND o.operation_id = e.operation_id
                         WHERE e.session_id = ?1 AND +e.kind IN ({placeholders})
                         ORDER BY e.sequence DESC"
                    )
                }
            };
            let mut statement = transaction.prepare(&sql).map_err(sqlite_error)?;
            let bound = std::iter::once(session_key.as_str()).chain(kinds.iter().copied());
            let rows = statement
                .query_map(params_from_iter(bound), read_event_row)
                .map_err(sqlite_error)?;
            let mut found = None;
            for row in rows {
                let event = decode_event_row(row.map_err(sqlite_error)?)?;
                if let ControlFlow::Break(value) = visit(event) {
                    found = Some(value);
                    break;
                }
            }
            drop(statement);
            transaction.commit().map_err(sqlite_error)?;
            Ok(found)
        })
    }

    pub(crate) fn verify_events_gapless(&self, session_id: SessionId) -> Result<(), KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            verify_session_events_gapless(&transaction, session_id)?;
            transaction.commit().map_err(sqlite_error)?;
            Ok(())
        })
    }

    pub(crate) fn scoped_events(
        &self,
        session_id: SessionId,
        active_operation_id: OperationId,
        scope: EventScope,
    ) -> Result<Vec<SemanticEvent>, KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            let page =
                load_scoped_event_page(&transaction, session_id, active_operation_id, scope)?;
            transaction.commit().map_err(sqlite_error)?;
            Ok(page.events)
        })
    }
}

pub(crate) fn verify_session_events_gapless(
    connection: &rusqlite::Connection,
    session_id: SessionId,
) -> Result<u64, KernelError> {
    let session_key = session_id.to_string();
    let high_water_i64 = connection
        .prepare_cached("SELECT next_event_sequence FROM sessions WHERE session_id = ?1")
        .map_err(sqlite_error)?
        .query_row([&session_key], |row| row.get::<_, i64>(0))
        .map_err(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => KernelError::SessionNotFound(session_id),
            other => sqlite_error(other),
        })?;
    let high_water = from_sql_integer(high_water_i64, "event high-water mark")?;
    let (count, min_seq, max_seq): (i64, Option<i64>, Option<i64>) = connection
        .prepare_cached(
            "SELECT COUNT(*), MIN(sequence), MAX(sequence)
             FROM semantic_events WHERE session_id = ?1",
        )
        .map_err(sqlite_error)?
        .query_row([&session_key], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .map_err(sqlite_error)?;
    let gapless = if high_water_i64 == 0 {
        count == 0
    } else {
        count == high_water_i64
            && min_seq == Some(0)
            && max_seq.and_then(|max| max.checked_add(1)) == Some(high_water_i64)
    };
    if !gapless {
        load_event_page(connection, session_id, EventCursor::START)?;
        return Err(KernelError::Corrupt(
            "semantic event sequence index disagreed with high-water mark".to_owned(),
        ));
    }
    Ok(high_water)
}

pub(crate) fn load_scoped_event_page(
    connection: &rusqlite::Connection,
    session_id: SessionId,
    active_operation_id: OperationId,
    scope: EventScope,
) -> Result<EventPage, KernelError> {
    match scope {
        EventScope::FullSession => load_event_page(connection, session_id, EventCursor::START),
        EventScope::ActiveOperation => {
            let high_water = verify_session_events_gapless(connection, session_id)?;
            let events = load_operation_events(connection, session_id, active_operation_id)?;
            Ok(EventPage {
                events,
                next_cursor: EventCursor::new(high_water),
            })
        }
        EventScope::FromCheckpoint {
            checkpoint_kind,
            boundary_field,
        } => {
            let high_water = verify_session_events_gapless(connection, session_id)?;
            let start = resolve_checkpoint_start(
                connection,
                session_id,
                active_operation_id,
                checkpoint_kind,
                boundary_field,
            )?
            .unwrap_or(0);
            load_event_page_from(connection, session_id, high_water, start)
        }
    }
}

fn load_operation_events(
    connection: &rusqlite::Connection,
    session_id: SessionId,
    operation_id: OperationId,
) -> Result<Vec<SemanticEvent>, KernelError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT e.event_id, e.operation_id, o.command_id,
                    e.sequence, e.kind, e.payload_json
             FROM semantic_events AS e
             JOIN operations AS o
               ON o.session_id = e.session_id AND o.operation_id = e.operation_id
             WHERE e.session_id = ?1 AND e.operation_id = ?2
             ORDER BY e.sequence",
        )
        .map_err(sqlite_error)?;
    let rows = statement
        .query_map(
            params![session_id.to_string(), operation_id.to_string()],
            read_event_row,
        )
        .map_err(sqlite_error)?;
    let mut events = Vec::new();
    for row in rows {
        events.push(decode_event_row(row.map_err(sqlite_error)?)?);
    }
    Ok(events)
}

fn resolve_checkpoint_start(
    connection: &rusqlite::Connection,
    session_id: SessionId,
    active_operation_id: OperationId,
    checkpoint_kind: &str,
    boundary_field: &str,
) -> Result<Option<u64>, KernelError> {
    let session_key = session_id.to_string();
    let mut statement = connection
        .prepare_cached(
            "SELECT sequence, payload_json
             FROM semantic_events
             WHERE session_id = ?1 AND kind = ?2
             ORDER BY sequence DESC
             LIMIT 2",
        )
        .map_err(sqlite_error)?;
    let checkpoints = statement
        .query_map(params![&session_key, checkpoint_kind], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(sqlite_error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite_error)?;
    let Some((latest_seq_raw, latest_payload)) = checkpoints.first() else {
        return Ok(None);
    };
    let latest_cp_seq = from_sql_integer(*latest_seq_raw, "checkpoint event sequence")?;
    let Some(latest_boundary) = parse_boundary(latest_payload, boundary_field) else {
        return Ok(None);
    };
    if latest_boundary >= latest_cp_seq {
        return Ok(None);
    }
    let prev_cp_seq = if let Some((prev_seq_raw, prev_payload)) = checkpoints.get(1) {
        let prev_seq = from_sql_integer(*prev_seq_raw, "checkpoint event sequence")?;
        let Some(prev_boundary) = parse_boundary(prev_payload, boundary_field) else {
            return Ok(None);
        };
        if prev_boundary >= prev_seq || prev_boundary >= latest_boundary {
            return Ok(None);
        }
        Some(prev_seq)
    } else {
        None
    };
    let Ok(boundary_i64) = i64::try_from(latest_boundary) else {
        return Ok(None);
    };
    let Some(boundary_op_id) = connection
        .query_row(
            "SELECT operation_id FROM semantic_events
             WHERE session_id = ?1 AND sequence = ?2",
            params![&session_key, boundary_i64],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(sqlite_error)?
    else {
        return Ok(None);
    };
    let Some(boundary_op_start) = connection
        .query_row(
            "SELECT MIN(sequence) FROM semantic_events
             WHERE session_id = ?1 AND operation_id = ?2",
            params![&session_key, boundary_op_id],
            |row| row.get::<_, Option<i64>>(0),
        )
        .map_err(sqlite_error)?
    else {
        return Ok(None);
    };
    let boundary_op_start =
        from_sql_integer(boundary_op_start, "checkpoint boundary operation start")?;
    let active_op_start = connection
        .query_row(
            "SELECT MIN(sequence) FROM semantic_events
             WHERE session_id = ?1 AND operation_id = ?2",
            params![&session_key, active_operation_id.to_string()],
            |row| row.get::<_, Option<i64>>(0),
        )
        .map_err(sqlite_error)?
        .map(|sequence| from_sql_integer(sequence, "active operation start"))
        .transpose()?;
    let start = active_op_start.map_or(boundary_op_start, |active| boundary_op_start.min(active));
    if prev_cp_seq.is_some_and(|prev| prev >= start) {
        return Ok(None);
    }
    Ok(Some(start))
}

fn parse_boundary(payload_json: &str, boundary_field: &str) -> Option<u64> {
    serde_json::from_str::<Value>(payload_json)
        .ok()?
        .get(boundary_field)?
        .as_u64()
}
