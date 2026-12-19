use std::path::Path;
#[cfg(test)]
use std::{path::PathBuf, sync::Arc};

use renoa_protocol::{
    CommandEnvelope, CommandId, CommandInput, PrincipalId, SurfaceRef, TargetRef,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{
    ControlError, NodeId, TaskEvent, TaskEventId, TaskEventKind, TaskId, TaskSpec, TaskSummary,
    control_schema::initialize,
    db_pool::ControlDb,
    event_store::{append_event, through_sequence},
};

#[derive(Debug, Clone)]
pub(crate) struct ControlStore {
    #[cfg(test)]
    pub(crate) path: Arc<PathBuf>,
    pub(crate) db: ControlDb,
}

#[derive(Debug, Clone)]
pub(crate) struct StoredTask {
    pub(crate) principal_id: PrincipalId,
    pub(crate) node_id: NodeId,
    pub(crate) target: TargetRef,
}

#[derive(Debug)]
pub(crate) struct AttachStart {
    pub(crate) through_sequence: Option<u64>,
    /// Unique event id at `through_sequence`, pinning subsequent replay pages
    /// to the exact task lifetime that `Attached` acknowledged.
    pub(crate) through_event_id: Option<TaskEventId>,
    pub(crate) first_page: Vec<TaskEvent>,
}

#[derive(Debug)]
pub(crate) enum CommandAdmission {
    NotAdmitted,
    Admitted {
        command: CommandEnvelope,
        event: Box<TaskEvent>,
    },
    Existing {
        command: CommandEnvelope,
        pending: bool,
    },
}

impl ControlStore {
    pub(crate) fn open(path: impl AsRef<Path>) -> Result<Self, ControlError> {
        let path = path.as_ref().to_path_buf();
        let db = ControlDb::open_initialized(path.clone(), initialize)?;
        Ok(Self {
            #[cfg(test)]
            path: Arc::new(path),
            db,
        })
    }

    pub(crate) async fn with_connection<T, F>(&self, operation: F) -> Result<T, ControlError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, ControlError> + Send + 'static,
    {
        self.db.with_connection(operation).await
    }

    pub(crate) async fn create_task(&self, task: TaskSpec) -> Result<(), ControlError> {
        self.with_connection(move |connection| insert_task(connection, &task))
            .await
    }

    pub(crate) async fn list_tasks(
        &self,
        principal_id: PrincipalId,
    ) -> Result<Vec<TaskSummary>, ControlError> {
        self.with_connection(move |connection| {
            crate::task_status::list_principal_tasks(connection, principal_id)
        })
        .await
    }

    pub(crate) async fn load_task(&self, task_id: TaskId) -> Result<StoredTask, ControlError> {
        self.with_connection(move |connection| load_task(connection, task_id))
            .await
    }

    pub(crate) async fn load_task_for_principal(
        &self,
        task_id: TaskId,
        principal_id: PrincipalId,
    ) -> Result<StoredTask, ControlError> {
        let task = self.load_task(task_id).await?;
        if task.principal_id != principal_id {
            return Err(task_not_found(task_id));
        }
        Ok(task)
    }

    pub(crate) async fn admit_command(
        &self,
        task_id: TaskId,
        principal_id: PrincipalId,
        surface: SurfaceRef,
        command_id: CommandId,
        input: CommandInput,
        allow_new: bool,
    ) -> Result<CommandAdmission, ControlError> {
        self.with_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            let task = load_task(&transaction, task_id)?;
            if task.principal_id != principal_id {
                return Err(task_not_found(task_id));
            }
            let command = CommandEnvelope {
                command_id,
                principal_id,
                surface,
                target: task.target.clone(),
                input,
                origin: None,
            };
            let command_json = serde_json::to_string(&command).map_err(json_error)?;
            let existing = transaction
                .query_row(
                    "SELECT command_json, EXISTS(
                        SELECT 1 FROM pending_executions
                        WHERE pending_executions.command_id = commands.command_id
                     )
                     FROM commands WHERE command_id = ?1",
                    [command_id.to_string()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
                )
                .optional()
                .map_err(sqlite_error)?;
            // A durable admission outranks today's availability policy so an
            // uncertain retry observes its original result.
            if let Some((stored_command, pending)) = existing {
                if stored_command != command_json {
                    return Err(ControlError::conflict(format!(
                        "command id {command_id} was already used with different content"
                    )));
                }
                return Ok(CommandAdmission::Existing { command, pending });
            }
            if !allow_new {
                return Ok(CommandAdmission::NotAdmitted);
            }

            let event = insert_command(&transaction, task_id, &command, &command_json)?;
            transaction.commit().map_err(sqlite_error)?;
            Ok(CommandAdmission::Admitted {
                command,
                event: Box::new(event),
            })
        })
        .await
    }

    /// Checks that `task_id` belongs to `principal_id`, validates
    /// `after_sequence` against durable history, and loads at most `page_size`
    /// initial replay events in one read transaction. Querying `task_events`
    /// before acknowledging `Attached` also surfaces journal storage failures
    /// under the attach request id, even for an empty task.
    pub(crate) async fn prepare_attach(
        &self,
        task_id: TaskId,
        principal_id: PrincipalId,
        after_sequence: Option<u64>,
        page_size: usize,
    ) -> Result<AttachStart, ControlError> {
        self.with_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            let next_sequence = transaction
                .query_row(
                    "SELECT next_sequence FROM tasks
                     WHERE task_id = ?1 AND principal_id = ?2",
                    params![task_id.to_string(), principal_id.to_string()],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(sqlite_error)?
                .ok_or_else(|| task_not_found(task_id))?;
            let through_sequence = through_sequence(next_sequence)?;
            if let Some(cursor) = after_sequence
                && through_sequence.is_none_or(|through| cursor > through)
            {
                return Err(ControlError::invalid(format!(
                    "task cursor {cursor} is ahead of durable task history"
                )));
            }
            let minimum = after_sequence
                .map_or(Some(0), |seq| seq.checked_add(1))
                .map(to_sql_integer)
                .transpose()?
                .unwrap_or(i64::MAX);
            let maximum = through_sequence
                .map(to_sql_integer)
                .transpose()?
                .unwrap_or(-1);
            let through_event_id = match through_sequence {
                Some(_) => transaction
                    .query_row(
                        "SELECT event_id FROM task_events
                         WHERE task_id = ?1 AND sequence = ?2",
                        params![task_id.to_string(), maximum],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(sqlite_error)?
                    .map(|event_id| Ok(TaskEventId::from_uuid(event_id.parse().map_err(id_error)?)))
                    .transpose()?,
                None => None,
            };
            let first_page = query_suffix_page(&transaction, task_id, minimum, maximum, page_size)?;
            Ok(AttachStart {
                through_sequence,
                through_event_id,
                first_page,
            })
        })
        .await
    }

    /// Loads one bounded page of durable task events in
    /// `[min_sequence, through_sequence]` after verifying that `task_id` still
    /// belongs to `principal_id` and still holds `through_event_id` at
    /// `through_sequence`, preventing cross-principal leaks or cross-lifetime
    /// history splices if a task is deleted and recreated mid-replay.
    pub(crate) async fn load_suffix_page(
        &self,
        task_id: TaskId,
        principal_id: PrincipalId,
        through_sequence: u64,
        through_event_id: TaskEventId,
        min_sequence: u64,
        limit: usize,
    ) -> Result<Vec<TaskEvent>, ControlError> {
        self.with_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            let owned: bool = transaction
                .query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM tasks WHERE task_id = ?1 AND principal_id = ?2
                     )",
                    params![task_id.to_string(), principal_id.to_string()],
                    |row| row.get(0),
                )
                .map_err(sqlite_error)?;
            if !owned {
                return Err(task_not_found(task_id));
            }
            let maximum = to_sql_integer(through_sequence)?;
            let current_tail: Option<String> = transaction
                .query_row(
                    "SELECT event_id FROM task_events
                     WHERE task_id = ?1 AND sequence = ?2",
                    params![task_id.to_string(), maximum],
                    |row| row.get(0),
                )
                .optional()
                .map_err(sqlite_error)?;
            if current_tail.as_deref() != Some(through_event_id.to_string().as_str()) {
                return Err(task_not_found(task_id));
            }
            let minimum = to_sql_integer(min_sequence)?;
            query_suffix_page(&transaction, task_id, minimum, maximum, limit)
        })
        .await
    }
}

fn query_suffix_page(
    connection: &Connection,
    task_id: TaskId,
    minimum: i64,
    maximum: i64,
    limit: usize,
) -> Result<Vec<TaskEvent>, ControlError> {
    let limit = i64::try_from(limit)
        .map_err(|_| ControlError::store("replay page limit exceeds SQLite i64 range"))?;
    let mut statement = connection
        .prepare(
            "SELECT event_id, sequence, kind_json
             FROM task_events
             WHERE task_id = ?1 AND sequence >= ?2 AND sequence <= ?3
             ORDER BY sequence
             LIMIT ?4",
        )
        .map_err(sqlite_error)?;
    let rows = statement
        .query_map(
            params![task_id.to_string(), minimum, maximum, limit],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .map_err(sqlite_error)?;
    let mut events = Vec::new();
    for row in rows {
        let (event_id, sequence, kind_json) = row.map_err(sqlite_error)?;
        events.push(TaskEvent {
            event_id: TaskEventId::from_uuid(event_id.parse().map_err(id_error)?),
            task_id,
            sequence: u64::try_from(sequence)
                .map_err(|_| ControlError::store("negative task event sequence"))?,
            kind: serde_json::from_str(&kind_json).map_err(json_error)?,
        });
    }
    Ok(events)
}

/// Admits a new command: its row, its `CommandSubmitted` record, and the
/// pending delivery that stays until its node acknowledges it. The caller owns
/// the transaction and has already checked that the command is new.
pub(crate) fn insert_command(
    transaction: &Transaction<'_>,
    task_id: TaskId,
    command: &CommandEnvelope,
    command_json: &str,
) -> Result<TaskEvent, ControlError> {
    let command_id = command.command_id;
    transaction
        .execute(
            "INSERT INTO commands (command_id, task_id, command_json)
             VALUES (?1, ?2, ?3)",
            params![command_id.to_string(), task_id.to_string(), command_json],
        )
        .map_err(sqlite_error)?;
    let event = append_event(
        transaction,
        task_id,
        &format!("command:{command_id}"),
        &TaskEventKind::CommandSubmitted {
            command: command.clone(),
        },
    )?;
    transaction
        .execute(
            "INSERT INTO pending_executions (command_id, task_sequence)
             VALUES (?1, ?2)",
            params![command_id.to_string(), to_sql_integer(event.sequence)?],
        )
        .map_err(sqlite_error)?;
    Ok(event)
}

pub(crate) fn insert_task(connection: &Connection, task: &TaskSpec) -> Result<(), ControlError> {
    let target_json = serde_json::to_string(&task.target).map_err(json_error)?;
    connection
        .execute(
            "INSERT INTO tasks (
                task_id, principal_id, node_id, target_json, next_sequence
             ) VALUES (?1, ?2, ?3, ?4, 0)",
            params![
                task.task_id.to_string(),
                task.principal_id.to_string(),
                task.node_id.to_string(),
                target_json,
            ],
        )
        .map_err(sqlite_error)?;
    Ok(())
}

pub(crate) fn load_task(
    connection: &Connection,
    task_id: TaskId,
) -> Result<StoredTask, ControlError> {
    let row = connection
        .query_row(
            "SELECT principal_id, node_id, target_json
             FROM tasks WHERE task_id = ?1",
            [task_id.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(sqlite_error)?
        .ok_or_else(|| task_not_found(task_id))?;
    Ok(StoredTask {
        principal_id: PrincipalId::from_uuid(row.0.parse().map_err(id_error)?),
        node_id: NodeId::from_uuid(row.1.parse().map_err(id_error)?),
        target: serde_json::from_str(&row.2).map_err(json_error)?,
    })
}

pub(crate) fn task_not_found(task_id: TaskId) -> ControlError {
    ControlError::not_found(format!("task {task_id} was not found"))
}

pub(crate) async fn blocking<T, F>(operation: F) -> Result<T, ControlError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, ControlError> + Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| ControlError::store(format!("SQLite worker failed: {error}")))?
}

pub(crate) fn to_sql_integer(value: u64) -> Result<i64, ControlError> {
    i64::try_from(value).map_err(|_| ControlError::store("integer exceeds SQLite i64 range"))
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the owned signature is required by Result::map_err"
)]
pub(crate) fn sqlite_error(error: rusqlite::Error) -> ControlError {
    ControlError::store(format!("SQLite error: {error}"))
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the owned signature is required by Result::map_err"
)]
pub(crate) fn json_error(error: serde_json::Error) -> ControlError {
    ControlError::store(format!("control serialization error: {error}"))
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the owned signature is required by Result::map_err"
)]
pub(crate) fn id_error(error: uuid::Error) -> ControlError {
    ControlError::store(format!("invalid stored identity: {error}"))
}
