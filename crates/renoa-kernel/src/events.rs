mod scoped;

use rusqlite::{TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(crate) use self::scoped::{load_scoped_event_page, verify_session_events_gapless};
use crate::{
    CommandId, EventId, Kernel, KernelError, NewEvent, OperationId, SessionId,
    admission::{from_sql_integer, parse_command_id, parse_operation_id},
    schema::sqlite_error,
};

/// The next unread session-local semantic event sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EventCursor(u64);

impl EventCursor {
    pub const START: Self = Self(0);

    #[must_use]
    pub const fn new(next_sequence: u64) -> Self {
        Self(next_sequence)
    }

    #[must_use]
    pub const fn next_sequence(self) -> u64 {
        self.0
    }
}

/// One portable semantic session fact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemanticEvent {
    pub event_id: EventId,
    pub operation_id: OperationId,
    pub command_id: CommandId,
    pub sequence: u64,
    pub kind: String,
    pub payload: Value,
}

/// A gapless page through one captured durable high-water mark.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventPage {
    pub events: Vec<SemanticEvent>,
    pub next_cursor: EventCursor,
}

pub(crate) fn validate_new_events(events: &[NewEvent]) -> Result<(), KernelError> {
    if events.iter().any(|event| event.kind.is_empty()) {
        Err(KernelError::InvalidDecision(
            "semantic event kind cannot be empty".to_owned(),
        ))
    } else {
        Ok(())
    }
}

impl Kernel {
    /// Reads semantic events at or after the supplied next-unread cursor.
    ///
    /// # Errors
    ///
    /// Rejects a cursor beyond the durable high-water mark.
    pub fn events_after(
        &self,
        session_id: SessionId,
        cursor: EventCursor,
    ) -> Result<EventPage, KernelError> {
        self.database.with_connection(|connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            let page = load_event_page(&transaction, session_id, cursor)?;
            transaction.commit().map_err(sqlite_error)?;
            Ok(page)
        })
    }
}

pub(crate) fn load_event_page(
    connection: &rusqlite::Connection,
    session_id: SessionId,
    cursor: EventCursor,
) -> Result<EventPage, KernelError> {
    let high_water = connection
        .query_row(
            "SELECT next_event_sequence FROM sessions WHERE session_id = ?1",
            [session_id.to_string()],
            |row| row.get::<_, i64>(0),
        )
        .map_err(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => KernelError::SessionNotFound(session_id),
            other => sqlite_error(other),
        })?;
    let high_water = from_sql_integer(high_water, "event high-water mark")?;
    if cursor.next_sequence() > high_water {
        return Err(KernelError::CursorAhead {
            cursor: cursor.next_sequence(),
            high_water,
        });
    }
    load_event_page_from(connection, session_id, high_water, cursor.next_sequence())
}

pub(super) fn load_event_page_from(
    connection: &rusqlite::Connection,
    session_id: SessionId,
    high_water: u64,
    start: u64,
) -> Result<EventPage, KernelError> {
    let start_i64 = i64::try_from(start)
        .map_err(|error| KernelError::Corrupt(format!("event cursor exceeds i64: {error}")))?;
    let events = load_events(connection, session_id, start_i64)?;
    validate_gapless(start, high_water, &events)?;
    Ok(EventPage {
        events,
        next_cursor: EventCursor::new(high_water),
    })
}

fn validate_gapless(
    start: u64,
    high_water: u64,
    events: &[SemanticEvent],
) -> Result<(), KernelError> {
    let mut expected = start;
    for event in events {
        if event.sequence != expected {
            return Err(KernelError::Corrupt(format!(
                "semantic event sequence {} was expected to be {expected}",
                event.sequence
            )));
        }
        expected = expected
            .checked_add(1)
            .ok_or_else(|| KernelError::Corrupt("event sequence overflowed".to_owned()))?;
    }
    if expected == high_water {
        Ok(())
    } else {
        Err(KernelError::Corrupt(format!(
            "semantic event replay ended at {expected}, below high-water mark {high_water}"
        )))
    }
}

pub(super) type EventRow = (String, String, String, i64, String, String);

pub(super) fn read_event_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EventRow> {
    Ok((
        row.get::<_, String>(0)?,
        row.get::<_, String>(1)?,
        row.get::<_, String>(2)?,
        row.get::<_, i64>(3)?,
        row.get::<_, String>(4)?,
        row.get::<_, String>(5)?,
    ))
}

pub(super) fn decode_event_row(row: EventRow) -> Result<SemanticEvent, KernelError> {
    let (event_id, operation_id, command_id, sequence, kind, payload) = row;
    Ok(SemanticEvent {
        event_id: parse_event_id(&event_id)?,
        operation_id: parse_operation_id(&operation_id)?,
        command_id: parse_command_id(&command_id)?,
        sequence: from_sql_integer(sequence, "event sequence")?,
        kind,
        payload: serde_json::from_str(&payload).map_err(crate::schema::json_error)?,
    })
}

pub(crate) fn load_events(
    connection: &rusqlite::Connection,
    session_id: SessionId,
    start: i64,
) -> Result<Vec<SemanticEvent>, KernelError> {
    let mut statement = connection
        .prepare_cached(
            "SELECT e.event_id, e.operation_id, o.command_id,
                    e.sequence, e.kind, e.payload_json
             FROM semantic_events AS e
             JOIN operations AS o
               ON o.session_id = e.session_id AND o.operation_id = e.operation_id
             WHERE e.session_id = ?1 AND e.sequence >= ?2
             ORDER BY e.sequence",
        )
        .map_err(sqlite_error)?;
    let rows = statement
        .query_map(params![session_id.to_string(), start], read_event_row)
        .map_err(sqlite_error)?;
    let mut events = Vec::new();
    for row in rows {
        events.push(decode_event_row(row.map_err(sqlite_error)?)?);
    }
    Ok(events)
}

fn parse_event_id(value: &str) -> Result<EventId, KernelError> {
    uuid::Uuid::parse_str(value)
        .map(EventId::from_uuid)
        .map_err(|error| KernelError::Corrupt(format!("invalid event id: {error}")))
}
