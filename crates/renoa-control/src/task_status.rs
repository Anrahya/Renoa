//! What a task's directory entry reports, from its latest command.
//!
//! A command has settled when its execution stream reached a terminal record;
//! the `command_states` view is the only place that reads that fact. The
//! status class of a terminal is one exhaustive `match`, so a new
//! `ExecutionTerminal` variant fails to compile until it is classified.

use renoa_protocol::{CommandId, ExecutionEventKind, ExecutionTerminal, PrincipalId};
use rusqlite::Connection;

use crate::{
    ControlError, TaskEventKind, TaskId, TaskStatus, TaskSummary,
    store::{id_error, json_error, sqlite_error},
};

/// The persisted terminal status class of a settled execution stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TerminalStatus {
    Idle,
    Failed,
}

impl TerminalStatus {
    /// Classifies an execution terminal into its task status class. Exhaustive
    /// over `ExecutionTerminal`, so a new variant fails to compile until classified.
    pub(crate) const fn from_terminal(terminal: &ExecutionTerminal) -> Self {
        match terminal {
            ExecutionTerminal::Completed | ExecutionTerminal::Cancelled { .. } => Self::Idle,
            ExecutionTerminal::Failed { .. } => Self::Failed,
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Failed => "failed",
        }
    }

    pub(crate) fn from_sql(value: &str) -> Result<Self, ControlError> {
        match value {
            "idle" => Ok(Self::Idle),
            "failed" => Ok(Self::Failed),
            other => Err(ControlError::store(format!(
                "unknown terminal status {other}"
            ))),
        }
    }

    pub(crate) const fn into_task_status(self) -> TaskStatus {
        match self {
            Self::Idle => TaskStatus::Idle,
            Self::Failed => TaskStatus::Failed,
        }
    }
}

/// Lists every task of `principal_id` with its derived status in one query.
/// Only the latest command counts, so an earlier unsettled command cannot hold
/// a task in `Working`.
pub(crate) fn list_principal_tasks(
    connection: &Connection,
    principal_id: PrincipalId,
) -> Result<Vec<TaskSummary>, ControlError> {
    let mut statement = connection
        .prepare(
            "SELECT t.task_id,
                    t.target_json,
                    t.next_sequence,
                    (SELECT CASE
                         WHEN settled = 0 THEN 'working'
                         WHEN terminal_status IS NOT NULL THEN terminal_status
                         ELSE 'missing'
                     END
                     FROM command_states
                     WHERE task_id = t.task_id
                     ORDER BY ordinal DESC
                     LIMIT 1) AS status
             FROM tasks t
             WHERE t.principal_id = ?1
             ORDER BY t.task_id",
        )
        .map_err(sqlite_error)?;
    let rows = statement
        .query_map([principal_id.to_string()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(sqlite_error)?;
    let mut tasks = Vec::new();
    for row in rows {
        let (task_id_raw, target_json, next_sequence, status_raw) = row.map_err(sqlite_error)?;
        let task_id = TaskId::from_uuid(task_id_raw.parse().map_err(id_error)?);
        let status = match status_raw.as_deref() {
            None => TaskStatus::Idle,
            Some("working") => TaskStatus::Working,
            Some("missing") => {
                return Err(ControlError::store(format!(
                    "settled command of task {task_id} has no terminal status"
                )));
            }
            Some(value) => TerminalStatus::from_sql(value)?.into_task_status(),
        };
        tasks.push(TaskSummary {
            task_id,
            target: serde_json::from_str(&target_json).map_err(json_error)?,
            status,
            through_sequence: crate::event_store::through_sequence(next_sequence)?,
        });
    }
    Ok(tasks)
}

/// The terminal record of a settled command, used during schema 18 -> 19
/// backfill. Reading the journal from its end finds it first.
pub(crate) fn terminal_of(
    connection: &Connection,
    task_id: TaskId,
    command_id: CommandId,
) -> Result<ExecutionTerminal, ControlError> {
    let mut statement = connection
        .prepare("SELECT kind_json FROM task_events WHERE task_id = ?1 ORDER BY sequence DESC")
        .map_err(sqlite_error)?;
    let rows = statement
        .query_map([task_id.to_string()], |row| row.get::<_, String>(0))
        .map_err(sqlite_error)?;
    for row in rows {
        let kind: TaskEventKind =
            serde_json::from_str(&row.map_err(sqlite_error)?).map_err(json_error)?;
        if let TaskEventKind::ExecutionEvent {
            command_id: cause,
            event,
        } = kind
            && cause == command_id
            && let ExecutionEventKind::ExecutionTerminated { terminal } = event.kind
        {
            return Ok(terminal);
        }
    }
    Err(ControlError::store(format!(
        "settled command {command_id} has no terminal record"
    )))
}
