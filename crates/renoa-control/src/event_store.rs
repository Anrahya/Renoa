use renoa_protocol::{CommandId, ExecutionEvent, ExecutionEventKind, ExecutionId, PrincipalId};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{
    ControlError, TaskEvent, TaskEventId, TaskEventKind, TaskId,
    agent_replies::AgentReply,
    store::{ControlStore, id_error, json_error, sqlite_error, to_sql_integer},
    task_status::TerminalStatus,
};

#[derive(Debug)]
pub(crate) struct ExecutionEventAdmission {
    pub(crate) through_execution_sequence: u64,
    pub(crate) events: Vec<TaskEvent>,
    /// The answer a newly terminal agent request admitted in the asker's task,
    /// committed with the events that caused it.
    pub(crate) reply: Option<AgentReply>,
}

impl ControlStore {
    /// Appends a batch of execution events. `replier` is the executing
    /// agent's advertised identity, which an answer to an agent's request carries.
    pub(crate) async fn append_execution_events(
        &self,
        task_id: TaskId,
        command_id: CommandId,
        events: Vec<ExecutionEvent>,
        replier: crate::agent_replies::Replier,
    ) -> Result<ExecutionEventAdmission, ControlError> {
        self.with_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            let mut admission =
                admit_execution_event_batch(&transaction, task_id, command_id, &events)?;
            admission.reply = crate::agent_replies::admit_reply(
                &transaction,
                task_id,
                command_id,
                &admission.events,
                &replier,
            )?;
            transaction.commit().map_err(sqlite_error)?;
            Ok(admission)
        })
        .await
    }
}

/// The last committed sequence of a task whose next sequence is
/// `next_sequence`, or `None` for an empty task. `attached` and `task_list`
/// both report this value.
pub(crate) fn through_sequence(next_sequence: i64) -> Result<Option<u64>, ControlError> {
    let next_sequence =
        u64::try_from(next_sequence).map_err(|_| ControlError::store("negative task sequence"))?;
    Ok(next_sequence.checked_sub(1))
}

fn admit_execution_event_batch(
    transaction: &Transaction<'_>,
    task_id: TaskId,
    command_id: CommandId,
    events: &[ExecutionEvent],
) -> Result<ExecutionEventAdmission, ControlError> {
    ensure_admitted_command(transaction, task_id, command_id)?;
    let Some(first) = events.first() else {
        return Err(ControlError::invalid("execution event batch is empty"));
    };
    let stream = load_execution_event_stream(transaction, command_id)?;
    let mut next_sequence = initial_execution_event_cursor(stream, first, command_id)?;
    validate_execution_event_batch(events)?;
    if first.sequence > next_sequence {
        return Err(ControlError::invalid(format!(
            "execution event batch starts at sequence {}; expected at most {next_sequence}",
            first.sequence
        )));
    }
    let mut terminal_status = stream.and_then(|stream| stream.terminal_status);
    let appended = append_contiguous_execution_events(
        transaction,
        task_id,
        command_id,
        events,
        &mut next_sequence,
        &mut terminal_status,
    )?;
    store_execution_event_cursor(
        transaction,
        command_id,
        first.execution_id,
        stream.is_some(),
        next_sequence,
        terminal_status,
    )?;
    Ok(ExecutionEventAdmission {
        through_execution_sequence: next_sequence
            .checked_sub(1)
            .ok_or_else(|| ControlError::store("execution event cursor did not advance"))?,
        events: appended,
        reply: None,
    })
}

fn initial_execution_event_cursor(
    stream: Option<StoredExecutionEventStream>,
    first: &ExecutionEvent,
    command_id: CommandId,
) -> Result<u64, ControlError> {
    match stream {
        Some(stream) if stream.execution_id == first.execution_id => Ok(stream.next_sequence),
        Some(stream) => Err(ControlError::conflict(format!(
            "command {command_id} is already bound to execution {}",
            stream.execution_id
        ))),
        None if first.sequence == 0 => Ok(0),
        None => Err(ControlError::invalid(
            "execution event stream must start at sequence zero",
        )),
    }
}

fn append_contiguous_execution_events(
    transaction: &Transaction<'_>,
    task_id: TaskId,
    command_id: CommandId,
    events: &[ExecutionEvent],
    next_sequence: &mut u64,
    terminal_status: &mut Option<TerminalStatus>,
) -> Result<Vec<TaskEvent>, ControlError> {
    let mut appended = Vec::with_capacity(events.len());
    for event in events {
        let source_id = format!("execution:{}", event.event_id);
        let kind = TaskEventKind::ExecutionEvent {
            command_id,
            event: event.clone(),
        };
        let existing = load_source_event(transaction, &source_id)?;
        validate_existing_source(existing.as_ref(), task_id, &kind, &source_id)?;
        if event.sequence < *next_sequence {
            if existing.is_none() {
                return Err(ControlError::conflict(format!(
                    "execution sequence {} was already accepted with another event identity",
                    event.sequence
                )));
            }
            continue;
        }
        if event.sequence > *next_sequence {
            return Err(ControlError::invalid(format!(
                "execution event sequence {} leaves a gap after {next_sequence}",
                event.sequence
            )));
        }
        if terminal_status.is_some() {
            return Err(ControlError::invalid(format!(
                "execution {} is already terminal",
                event.execution_id
            )));
        }
        if existing.is_none() {
            appended.push(append_event(transaction, task_id, &source_id, &kind)?);
        }
        *next_sequence = next_sequence
            .checked_add(1)
            .ok_or_else(|| ControlError::invalid("execution sequence overflow"))?;
        if let ExecutionEventKind::ExecutionTerminated { terminal } = &event.kind {
            *terminal_status = Some(TerminalStatus::from_terminal(terminal));
        }
    }
    Ok(appended)
}

fn validate_existing_source(
    existing: Option<&TaskEvent>,
    task_id: TaskId,
    kind: &TaskEventKind,
    source_id: &str,
) -> Result<(), ControlError> {
    if existing.is_some_and(|event| event.task_id != task_id || event.kind != *kind) {
        return Err(ControlError::conflict(format!(
            "event source {source_id} was already used with different content"
        )));
    }
    Ok(())
}

fn store_execution_event_cursor(
    transaction: &Transaction<'_>,
    command_id: CommandId,
    execution_id: ExecutionId,
    exists: bool,
    next_sequence: u64,
    terminal_status: Option<TerminalStatus>,
) -> Result<(), ControlError> {
    let next_sequence = to_sql_integer(next_sequence)?;
    let terminal = terminal_status.is_some();
    let status_text = terminal_status.map(TerminalStatus::as_str);
    if exists {
        transaction
            .execute(
                "UPDATE execution_event_streams
                 SET next_sequence = ?2, terminal = ?3, terminal_status = ?4
                 WHERE command_id = ?1",
                params![command_id.to_string(), next_sequence, terminal, status_text],
            )
            .map_err(sqlite_error)?;
    } else {
        transaction
            .execute(
                "INSERT INTO execution_event_streams (
                    command_id, execution_id, next_sequence, terminal, terminal_status
                 ) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    command_id.to_string(),
                    execution_id.to_string(),
                    next_sequence,
                    terminal,
                    status_text,
                ],
            )
            .map_err(sqlite_error)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy)]
struct StoredExecutionEventStream {
    execution_id: ExecutionId,
    next_sequence: u64,
    terminal_status: Option<TerminalStatus>,
}

fn load_execution_event_stream(
    transaction: &Transaction<'_>,
    command_id: CommandId,
) -> Result<Option<StoredExecutionEventStream>, ControlError> {
    let row = transaction
        .query_row(
            "SELECT execution_id, next_sequence, terminal, terminal_status
             FROM execution_event_streams WHERE command_id = ?1",
            [command_id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()
        .map_err(sqlite_error)?;
    row.map(|(execution_id, next_sequence, terminal, status_raw)| {
        let terminal_status = match (terminal, status_raw.as_deref()) {
            (false, None) => None,
            (true, Some(value)) => Some(TerminalStatus::from_sql(value)?),
            (true, None) => {
                return Err(ControlError::store(format!(
                    "settled execution stream for command {command_id} has no terminal status"
                )));
            }
            (false, Some(_)) => {
                return Err(ControlError::store(format!(
                    "unsettled execution stream for command {command_id} has a terminal status"
                )));
            }
        };
        Ok(StoredExecutionEventStream {
            execution_id: ExecutionId::from_uuid(execution_id.parse().map_err(id_error)?),
            next_sequence: u64::try_from(next_sequence)
                .map_err(|_| ControlError::store("negative execution event sequence"))?,
            terminal_status,
        })
    })
    .transpose()
}

fn ensure_admitted_command(
    transaction: &Transaction<'_>,
    task_id: TaskId,
    command_id: CommandId,
) -> Result<(), ControlError> {
    let admitted = transaction
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM commands WHERE command_id = ?1 AND task_id = ?2
             )",
            params![command_id.to_string(), task_id.to_string()],
            |row| row.get::<_, bool>(0),
        )
        .map_err(sqlite_error)?;
    if !admitted {
        return Err(ControlError::not_found(format!(
            "command {command_id} was not admitted for task {task_id}"
        )));
    }
    Ok(())
}

fn validate_execution_event_batch(events: &[ExecutionEvent]) -> Result<(), ControlError> {
    let first = events.first().expect("batch is non-empty");
    let execution_id = first.execution_id;
    for (offset, event) in events.iter().enumerate() {
        let final_event = offset + 1 == events.len();
        let offset = u64::try_from(offset)
            .map_err(|_| ControlError::invalid("execution event batch is too large"))?;
        let sequence = first
            .sequence
            .checked_add(offset)
            .ok_or_else(|| ControlError::invalid("execution sequence overflow"))?;
        if event.execution_id != execution_id || event.sequence != sequence {
            return Err(ControlError::invalid(
                "execution event batch must continue one contiguous execution",
            ));
        }
        match &event.kind {
            ExecutionEventKind::ExecutionStarted if sequence == 0 => {}
            ExecutionEventKind::ExecutionStarted => {
                return Err(ControlError::invalid(
                    "execution_started must be sequence zero",
                ));
            }
            ExecutionEventKind::ExecutionTerminated { .. } if !final_event => {
                return Err(ControlError::invalid(
                    "execution_terminated must be the final event",
                ));
            }
            _ if sequence == 0 => {
                return Err(ControlError::invalid(
                    "execution event stream must start with execution_started",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

fn load_source_event(
    transaction: &Transaction<'_>,
    source_id: &str,
) -> Result<Option<TaskEvent>, ControlError> {
    let row = transaction
        .query_row(
            "SELECT event_id, task_id, sequence, kind_json
             FROM task_events WHERE source_id = ?1",
            [source_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .optional()
        .map_err(sqlite_error)?;
    row.map(|(event_id, task_id, sequence, kind_json)| {
        Ok(TaskEvent {
            event_id: TaskEventId::from_uuid(event_id.parse().map_err(id_error)?),
            task_id: TaskId::from_uuid(task_id.parse().map_err(id_error)?),
            sequence: u64::try_from(sequence)
                .map_err(|_| ControlError::store("negative task event sequence"))?,
            kind: serde_json::from_str(&kind_json).map_err(json_error)?,
        })
    })
    .transpose()
}

/// Appends one record to its task's journal. Every journalled record passes
/// here, so a record that wakes the owner marks the wake in the same
/// transaction (`push_wake`), unless its command was submitted quiet.
pub(crate) fn append_event(
    transaction: &Transaction<'_>,
    task_id: TaskId,
    source_id: &str,
    kind: &TaskEventKind,
) -> Result<TaskEvent, ControlError> {
    let (sequence, principal_id) = transaction
        .query_row(
            "SELECT next_sequence, principal_id FROM tasks WHERE task_id = ?1",
            [task_id.to_string()],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(sqlite_error)?;
    let sequence =
        u64::try_from(sequence).map_err(|_| ControlError::store("negative task sequence"))?;
    if crate::push_wake::wake_reason(kind).is_some()
        && !crate::push_wake::of_quiet_command(transaction, kind)?
    {
        let principal_id = PrincipalId::from_uuid(principal_id.parse().map_err(id_error)?);
        crate::push_wake::record(transaction, principal_id, false)?;
    }
    let event = TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence,
        kind: kind.clone(),
    };
    transaction
        .execute(
            "INSERT INTO task_events (
                event_id, task_id, sequence, source_id, kind_json
             ) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                event.event_id.to_string(),
                task_id.to_string(),
                to_sql_integer(sequence)?,
                source_id,
                serde_json::to_string(kind).map_err(json_error)?,
            ],
        )
        .map_err(sqlite_error)?;
    transaction
        .execute(
            "UPDATE tasks SET next_sequence = ?2 WHERE task_id = ?1",
            params![task_id.to_string(), to_sql_integer(sequence + 1)?],
        )
        .map_err(sqlite_error)?;
    Ok(event)
}
