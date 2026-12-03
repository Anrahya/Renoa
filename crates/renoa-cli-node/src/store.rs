//! Durable SQLite ledger for `renoa-cli-node`:
//! - task -> CLI session ID mappings
//! - admitted command deduplication and stop ledger (surviving Stop-before-Execute)
//! - 0-indexed contiguous execution event outbox

mod schema;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use renoa_protocol::{
    CommandEnvelope, CommandId, ExecutionEvent, ExecutionEventId, ExecutionEventKind, ExecutionId,
};
use renoa_rcp_wire::TaskId;
use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};
use tokio::task::spawn_blocking;

use self::schema::{initialize, now_ms, open_conn, store_err};
use crate::NodeError;

#[derive(Debug, Clone)]
pub(crate) struct CommandRecord {
    pub(crate) task_id: TaskId,
    pub(crate) command: CommandEnvelope,
    pub(crate) execution_id: ExecutionId,
    pub(crate) admission_acked: bool,
    pub(crate) terminal: bool,
    pub(crate) published_through: Option<u64>,
}

#[derive(Clone)]
pub(crate) struct CliStore {
    path: Arc<PathBuf>,
    _state_lock: Arc<std::fs::File>,
}

impl CliStore {
    pub(crate) fn open(path: &Path) -> Result<Self, NodeError> {
        let lock = initialize(path)?;
        Ok(Self {
            path: Arc::new(path.to_path_buf()),
            _state_lock: Arc::new(lock),
        })
    }

    pub(crate) async fn admit_command(
        &self,
        task_id: TaskId,
        command: CommandEnvelope,
    ) -> Result<CommandRecord, NodeError> {
        let path = Arc::clone(&self.path);
        blocking(move || {
            let mut conn = open_conn(&path)?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(store_err)?;
            let cmd_id = command.command_id.to_string();
            if let Some(mut existing) = load_command(&tx, &cmd_id)? {
                if existing.task_id != task_id || existing.command != command {
                    return Err(NodeError::Protocol(format!(
                        "coordinator redelivered command {cmd_id} with different task or payload"
                    )));
                }
                // Redelivery means the coordinator may not have received our ack yet.
                tx.execute(
                    "UPDATE commands SET admission_acked = 0 WHERE command_id = ?1",
                    [&cmd_id],
                )
                .map_err(store_err)?;
                existing.admission_acked = false;
                tx.commit().map_err(store_err)?;
                return Ok(existing);
            }
            let next_seq: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(admission_seq), 0) + 1 FROM commands WHERE task_id = ?1",
                    [task_id.to_string()],
                    |row| row.get(0),
                )
                .map_err(store_err)?;
            let execution_id = ExecutionId::new();
            let command_json = serde_json::to_string(&command)?;
            tx.execute(
                "INSERT INTO commands (
                    command_id, task_id, admission_seq, target, command_json, execution_id
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    cmd_id,
                    task_id.to_string(),
                    next_seq,
                    command.target.as_str(),
                    command_json,
                    execution_id.to_string(),
                ],
            )
            .map_err(store_err)?;
            tx.execute(
                "INSERT OR IGNORE INTO task_sessions (task_id, target, cli_session_id)
                 VALUES (?1, ?2, NULL)",
                params![task_id.to_string(), command.target.as_str()],
            )
            .map_err(store_err)?;
            let record = load_command(&tx, &cmd_id)?.ok_or_else(|| {
                NodeError::Store(format!("admitted command {cmd_id} disappeared"))
            })?;
            tx.commit().map_err(store_err)?;
            Ok(record)
        })
        .await
    }

    pub(crate) async fn mark_admission_acked(
        &self,
        command_id: CommandId,
    ) -> Result<(), NodeError> {
        let path = Arc::clone(&self.path);
        blocking(move || {
            let conn = open_conn(&path)?;
            conn.execute(
                "UPDATE commands SET admission_acked = 1 WHERE command_id = ?1",
                [command_id.to_string()],
            )
            .map_err(store_err)?;
            Ok(())
        })
        .await
    }

    /// Persists a stop in the dedicated `stops` table so stops arriving before
    /// `Execute` are never lost.
    pub(crate) async fn record_stop(
        &self,
        task_id: TaskId,
        command_id: CommandId,
    ) -> Result<(), NodeError> {
        let path = Arc::clone(&self.path);
        blocking(move || {
            let mut conn = open_conn(&path)?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(store_err)?;
            let cmd_id = command_id.to_string();
            let task_str = task_id.to_string();
            if let Some(existing) = load_command(&tx, &cmd_id)?
                && existing.task_id != task_id
            {
                return Err(NodeError::Protocol(format!(
                    "stop for command {cmd_id} named task {task_str}, expected {}",
                    existing.task_id
                )));
            }
            tx.execute(
                "INSERT OR IGNORE INTO stops (command_id, task_id) VALUES (?1, ?2)",
                params![cmd_id, task_str],
            )
            .map_err(store_err)?;
            tx.commit().map_err(store_err)?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn stop_requested(&self, command_id: CommandId) -> Result<bool, NodeError> {
        let path = Arc::clone(&self.path);
        blocking(move || {
            let conn = open_conn(&path)?;
            let exists: i64 = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM stops WHERE command_id = ?1)",
                    [command_id.to_string()],
                    |row| row.get(0),
                )
                .map_err(store_err)?;
            Ok(exists != 0)
        })
        .await
    }

    pub(crate) async fn append_events(
        &self,
        command_id: CommandId,
        kinds: Vec<ExecutionEventKind>,
    ) -> Result<(), NodeError> {
        let path = Arc::clone(&self.path);
        blocking(move || {
            let mut conn = open_conn(&path)?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(store_err)?;
            let cmd_id = command_id.to_string();
            let Some(record) = load_command(&tx, &cmd_id)? else {
                return Err(NodeError::Store(format!("unknown command {cmd_id}")));
            };
            if record.terminal {
                tx.commit().map_err(store_err)?;
                return Ok(());
            }
            let next_seq: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(sequence) + 1, 0) FROM execution_events WHERE command_id = ?1",
                    [&cmd_id],
                    |row| row.get(0),
                )
                .map_err(store_err)?;
            let start_seq = u64::try_from(next_seq)
                .map_err(|_| NodeError::Store("negative event sequence".to_owned()))?;
            let mut became_terminal = false;
            for (seq, kind) in (start_seq..).zip(kinds) {
                match &kind {
                    ExecutionEventKind::ExecutionStarted if seq != 0 => {
                        return Err(NodeError::Store(format!(
                            "refusing duplicate execution_started at sequence {seq} for {cmd_id}"
                        )));
                    }
                    ExecutionEventKind::ExecutionStarted => {}
                    _ if seq == 0 => {
                        return Err(NodeError::Store(format!(
                            "execution stream for {cmd_id} must begin with execution_started"
                        )));
                    }
                    ExecutionEventKind::ExecutionTerminated { .. } => {
                        became_terminal = true;
                    }
                    _ => {}
                }
                let event = ExecutionEvent {
                    event_id: ExecutionEventId::new(),
                    execution_id: record.execution_id,
                    sequence: seq,
                    recorded_at_ms: now_ms(),
                    kind,
                };
                let seq_i64 = i64::try_from(seq)
                    .map_err(|_| NodeError::Store("sequence overflow".to_owned()))?;
                let json = serde_json::to_string(&event)?;
                tx.execute(
                    "INSERT INTO execution_events (command_id, sequence, event_json)
                     VALUES (?1, ?2, ?3)",
                    params![cmd_id, seq_i64, json],
                )
                .map_err(store_err)?;
            }
            if became_terminal {
                tx.execute(
                    "UPDATE commands SET terminal = 1 WHERE command_id = ?1",
                    [&cmd_id],
                )
                .map_err(store_err)?;
            }
            tx.commit().map_err(store_err)?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn advance_publication(
        &self,
        command_id: CommandId,
        through_sequence: u64,
    ) -> Result<(), NodeError> {
        let path = Arc::clone(&self.path);
        blocking(move || {
            let conn = open_conn(&path)?;
            let through = i64::try_from(through_sequence)
                .map_err(|_| NodeError::Store("sequence overflow".to_owned()))?;
            conn.execute(
                "UPDATE commands
                 SET published_through = CASE
                     WHEN published_through IS NULL OR published_through < ?2 THEN ?2
                     ELSE published_through
                 END
                 WHERE command_id = ?1",
                params![command_id.to_string(), through],
            )
            .map_err(store_err)?;
            Ok(())
        })
        .await
    }

    /// Loads commands that have not yet started (no events recorded) and are non-terminal.
    pub(crate) async fn load_runnable(&self) -> Result<Vec<CommandRecord>, NodeError> {
        let path = Arc::clone(&self.path);
        blocking(move || {
            let conn = open_conn(&path)?;
            let ids = query_strings(
                &conn,
                "SELECT c.command_id FROM commands c
                 WHERE c.terminal = 0
                   AND NOT EXISTS (
                       SELECT 1 FROM execution_events e WHERE e.command_id = c.command_id
                   )
                 ORDER BY c.task_id ASC, c.admission_seq ASC",
                [],
            )?;
            ids.into_iter()
                .filter_map(|id| load_command(&conn, &id).transpose())
                .collect()
        })
        .await
    }

    /// Loads commands that still need admission ack, have unpublished events,
    /// or are still non-terminal (so later commands on the same task wait).
    pub(crate) async fn load_pending_publications(
        &self,
    ) -> Result<Vec<(CommandRecord, Vec<ExecutionEvent>)>, NodeError> {
        let path = Arc::clone(&self.path);
        blocking(move || {
            let conn = open_conn(&path)?;
            let ids = query_strings(
                &conn,
                "SELECT c.command_id FROM commands c
                 WHERE c.admission_acked = 0
                    OR c.terminal = 0
                    OR EXISTS (
                        SELECT 1 FROM execution_events e
                        WHERE e.command_id = c.command_id
                          AND (c.published_through IS NULL OR e.sequence > c.published_through)
                    )
                 ORDER BY c.task_id ASC, c.admission_seq ASC",
                [],
            )?;
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                let Some(record) = load_command(&conn, &id)? else {
                    continue;
                };
                let after = match record.published_through {
                    Some(seq) => i64::try_from(seq)
                        .map_err(|_| NodeError::Store("sequence overflow".to_owned()))?,
                    None => -1_i64,
                };
                let raw = query_strings(
                    &conn,
                    "SELECT event_json FROM execution_events
                     WHERE command_id = ?1 AND sequence > ?2
                     ORDER BY sequence ASC",
                    params![id, after],
                )?;
                let events = raw
                    .into_iter()
                    .map(|json| {
                        serde_json::from_str::<ExecutionEvent>(&json).map_err(NodeError::from)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                out.push((record, events));
            }
            Ok(out)
        })
        .await
    }

    pub(crate) async fn get_session_id(
        &self,
        task_id: TaskId,
    ) -> Result<Option<String>, NodeError> {
        let path = Arc::clone(&self.path);
        blocking(move || {
            let conn = open_conn(&path)?;
            let sid: Option<Option<String>> = conn
                .query_row(
                    "SELECT cli_session_id FROM task_sessions WHERE task_id = ?1",
                    [task_id.to_string()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(store_err)?;
            Ok(sid.flatten())
        })
        .await
    }

    pub(crate) async fn set_session_id(
        &self,
        task_id: TaskId,
        target: String,
        session_id: Option<String>,
    ) -> Result<(), NodeError> {
        let path = Arc::clone(&self.path);
        blocking(move || {
            let conn = open_conn(&path)?;
            conn.execute(
                "INSERT INTO task_sessions (task_id, target, cli_session_id)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(task_id) DO UPDATE SET cli_session_id = excluded.cli_session_id",
                params![task_id.to_string(), target, session_id],
            )
            .map_err(store_err)?;
            Ok(())
        })
        .await
    }
}

fn load_command(conn: &Connection, command_id: &str) -> Result<Option<CommandRecord>, NodeError> {
    let row = conn
        .query_row(
            "SELECT task_id, command_json, execution_id, admission_acked, terminal, published_through
             FROM commands WHERE command_id = ?1",
            [command_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                ))
            },
        )
        .optional()
        .map_err(store_err)?;
    let Some((task_str, command_json, exec_str, admission_acked, terminal, published_through)) =
        row
    else {
        return Ok(None);
    };
    let task_id = uuid::Uuid::parse_str(&task_str)
        .map(TaskId::from_uuid)
        .map_err(|_| NodeError::Store(format!("corrupt task_id {task_str}")))?;
    let command: CommandEnvelope = serde_json::from_str(&command_json)?;
    let execution_id = uuid::Uuid::parse_str(&exec_str)
        .map(ExecutionId::from_uuid)
        .map_err(|_| NodeError::Store(format!("corrupt execution_id {exec_str}")))?;
    let published_through = published_through
        .map(|val| u64::try_from(val).map_err(|_| NodeError::Store("negative sequence".to_owned())))
        .transpose()?;
    Ok(Some(CommandRecord {
        task_id,
        command,
        execution_id,
        admission_acked: admission_acked != 0,
        terminal: terminal != 0,
        published_through,
    }))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, NodeError> + Send + 'static,
) -> Result<T, NodeError> {
    spawn_blocking(work)
        .await
        .map_err(|error| NodeError::Store(format!("storage worker panicked: {error}")))?
}

fn query_strings(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<String>, NodeError> {
    let mut stmt = conn.prepare(sql).map_err(store_err)?;
    let rows = stmt
        .query_map(params, |row| row.get::<_, String>(0))
        .map_err(store_err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(store_err)
}
