//! SQLite schema, private permissions, and startup recovery for interrupted turns.

use std::{
    fs::{self, File, OpenOptions, TryLockError},
    os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use renoa_protocol::{
    ExecutionEvent, ExecutionEventId, ExecutionEventKind, ExecutionId, ExecutionTerminal,
};
use rusqlite::{Connection, TransactionBehavior, params};

use crate::NodeError;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS task_sessions (
    task_id TEXT PRIMARY KEY,
    target TEXT NOT NULL,
    cli_session_id TEXT
);

CREATE TABLE IF NOT EXISTS commands (
    command_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL,
    admission_seq INTEGER NOT NULL,
    target TEXT NOT NULL,
    command_json TEXT NOT NULL,
    execution_id TEXT NOT NULL,
    admission_acked INTEGER NOT NULL DEFAULT 0,
    terminal INTEGER NOT NULL DEFAULT 0,
    published_through INTEGER
);

CREATE TABLE IF NOT EXISTS stops (
    command_id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS execution_events (
    command_id TEXT NOT NULL,
    sequence INTEGER NOT NULL,
    event_json TEXT NOT NULL,
    PRIMARY KEY (command_id, sequence)
);
";

pub(super) fn initialize(path: &Path) -> Result<File, NodeError> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    let lock = acquire_state_lock(&parent.join("cli-node.lock"))?;
    let mut conn = open_conn(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    conn.execute_batch(SCHEMA).map_err(store_err)?;
    fail_interrupted_executions(&mut conn)?;
    Ok(lock)
}

fn acquire_state_lock(lock_path: &Path) -> Result<File, NodeError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(lock_path)?;
    fs::set_permissions(lock_path, fs::Permissions::from_mode(0o600))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => Err(NodeError::Configuration(format!(
            "state directory `{}` is already locked by another renoa-cli-node process",
            lock_path.parent().unwrap_or(lock_path).display()
        ))),
        Err(TryLockError::Error(error)) => Err(NodeError::Io(error)),
    }
}

pub(super) fn open_conn(path: &Path) -> Result<Connection, NodeError> {
    let conn = Connection::open(path).map_err(store_err)?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(store_err)?;
    conn.pragma_update(None, "synchronous", "FULL")
        .map_err(store_err)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(store_err)?;
    Ok(conn)
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "used directly as map_err callback"
)]
pub(super) fn store_err(error: rusqlite::Error) -> NodeError {
    NodeError::Store(error.to_string())
}

pub(super) fn now_ms() -> i64 {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    i64::try_from(millis).unwrap_or(i64::MAX)
}

fn fail_interrupted_executions(conn: &mut Connection) -> Result<(), NodeError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(store_err)?;
    let interrupted: Vec<(String, String, i64)> = {
        let mut stmt = tx
            .prepare(
                "SELECT c.command_id, c.execution_id, MAX(e.sequence)
                 FROM commands c
                 JOIN execution_events e ON e.command_id = c.command_id
                 WHERE c.terminal = 0
                 GROUP BY c.command_id",
            )
            .map_err(store_err)?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .map_err(store_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(store_err)?
    };
    for (command_id, exec_str, max_seq) in interrupted {
        let execution_id = uuid::Uuid::parse_str(&exec_str)
            .map(ExecutionId::from_uuid)
            .map_err(|_| NodeError::Store(format!("corrupt execution_id {exec_str}")))?;
        let next_seq = u64::try_from(max_seq + 1)
            .map_err(|_| NodeError::Store("sequence overflow".to_owned()))?;
        let event = ExecutionEvent {
            event_id: ExecutionEventId::new(),
            execution_id,
            sequence: next_seq,
            recorded_at_ms: now_ms(),
            kind: ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Failed {
                    error: "CLI bridge restarted while turn was running".to_owned(),
                },
            },
        };
        let json = serde_json::to_string(&event)?;
        tx.execute(
            "INSERT INTO execution_events (command_id, sequence, event_json)
             VALUES (?1, ?2, ?3)",
            params![command_id, max_seq + 1, json],
        )
        .map_err(store_err)?;
        tx.execute(
            "UPDATE commands SET terminal = 1 WHERE command_id = ?1",
            [&command_id],
        )
        .map_err(store_err)?;
    }
    tx.commit().map_err(store_err)?;
    Ok(())
}
