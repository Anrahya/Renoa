//! Non-owning projections of committed execution state, without payload hydration.

use std::{path::Path, time::Duration};

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::{
    AgentId, CommandId, KernelError, OperationId, OperationStatus, SessionId,
    admission::{from_sql_integer, parse_agent_id, parse_command_id, parse_operation_id},
    operation_phase::OperationPhase,
    schema::{OPERATION_STATE_VERSION, SCHEMA_VERSION, sqlite_error},
};

/// The oldest schema whose sessions and operations tables match the current
/// ones. Observation reads nothing else and never migrates, so a session not
/// opened since schema 4 released requests or schema 6 added partial indexes
/// and released outcomes is still observed.
const OBSERVED_SINCE: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationObservation {
    pub operation_id: OperationId,
    pub command_id: CommandId,
    pub position: u64,
    pub status: OperationStatus,
}

/// Committed state, not a process heartbeat. An unfinished operation can outlive
/// its worker; `Running` alone does not prove a process is currently making progress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionObservation {
    pub agent_id: AgentId,
    pub event_count: u64,
    pub queued_operations: u64,
    pub active_operation: Option<OperationObservation>,
    pub latest_operation: Option<OperationObservation>,
}

/// Reads one existing session without acquiring execution ownership or migrating
/// storage. One `SQLite` read transaction covers the entire projection. No command,
/// checkpoint, effect payload, or transcript is loaded.
///
/// # Errors
/// Returns missing storage/session, incompatible schema, corruption or read errors.
pub fn observe_session(
    path: &Path,
    session_id: SessionId,
) -> Result<SessionObservation, KernelError> {
    let mut db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(sqlite_error)?;
    db.busy_timeout(Duration::from_secs(5))
        .map_err(sqlite_error)?;
    let tx = db.transaction().map_err(sqlite_error)?;
    let version: u32 = tx
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(sqlite_error)?;
    if !(OBSERVED_SINCE..=SCHEMA_VERSION).contains(&version) {
        return Err(KernelError::UnsupportedSchema {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    let (agent, active, event_count): (String, Option<String>, i64) = tx.query_row(
        "SELECT agent_id, active_operation_id, next_event_sequence FROM sessions WHERE session_id=?1",
        [session_id.to_string()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).optional().map_err(sqlite_error)?.ok_or(KernelError::SessionNotFound(session_id))?;
    let queued: i64 = tx
        .query_row(
            "SELECT count(*) FROM operations WHERE session_id=?1 AND phase='queued'",
            [session_id.to_string()],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    let active_operation = active
        .as_deref()
        .map(|id| {
            operation_by_id(&tx, session_id, id)?.ok_or_else(|| {
                KernelError::Corrupt("active operation does not belong to its session".to_owned())
            })
        })
        .transpose()?;
    let latest_operation = latest_operation(&tx, session_id)?;
    let snapshot = SessionObservation {
        agent_id: parse_agent_id(&agent)?,
        event_count: from_sql_integer(event_count, "event count")?,
        queued_operations: from_sql_integer(queued, "queued operation count")?,
        active_operation,
        latest_operation,
    };
    tx.commit().map_err(sqlite_error)?;
    Ok(snapshot)
}

fn operation_by_id(
    db: &Connection,
    session: SessionId,
    id: &str,
) -> Result<Option<OperationObservation>, KernelError> {
    db.query_row(
        "SELECT operation_id, command_id, position, phase, state_version FROM operations
         WHERE session_id = ?1 AND operation_id = ?2",
        rusqlite::params![session.to_string(), id],
        read_operation_row,
    )
    .optional()
    .map_err(sqlite_error)?
    .map(decode_operation_row)
    .transpose()
}

fn latest_operation(
    db: &Connection,
    session: SessionId,
) -> Result<Option<OperationObservation>, KernelError> {
    db.query_row(
        "SELECT operation_id, command_id, position, phase, state_version FROM operations
         WHERE session_id = ?1 ORDER BY position DESC LIMIT 1",
        [session.to_string()],
        read_operation_row,
    )
    .optional()
    .map_err(sqlite_error)?
    .map(decode_operation_row)
    .transpose()
}

fn read_operation_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, i64, String, u32)> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
    ))
}

fn decode_operation_row(
    (operation_id, command_id, position, phase, version): (String, String, i64, String, u32),
) -> Result<OperationObservation, KernelError> {
    if version != OPERATION_STATE_VERSION {
        return Err(KernelError::UnsupportedStateVersion {
            found: version,
            supported: OPERATION_STATE_VERSION,
        });
    }
    Ok(OperationObservation {
        operation_id: parse_operation_id(&operation_id)?,
        command_id: parse_command_id(&command_id)?,
        position: from_sql_integer(position, "operation position")?,
        status: OperationPhase::from_database(&phase)?.status(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AgentId, Command, Kernel};

    struct ObservingLoop {
        path: std::path::PathBuf,
        session: SessionId,
        fail: bool,
    }

    impl crate::LoopPlugin for ObservingLoop {
        fn decide(&self, _: crate::LoopInput) -> Result<crate::LoopDecision, crate::LoopError> {
            let view =
                observe_session(&self.path, self.session).expect("observe inside executing loop");
            assert_eq!(
                view.active_operation.expect("active operation").status,
                OperationStatus::Running
            );
            if self.fail {
                return Err(crate::LoopError::new("injected interruption"));
            }
            Ok(crate::LoopDecision::Complete {
                checkpoint: crate::Checkpoint::new(1, serde_json::json!({})),
                events: vec![crate::NewEvent::new("done", serde_json::json!({}))],
            })
        }
    }

    #[tokio::test]
    async fn observes_execution_interruption_and_completion_without_claiming_liveness() {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("kernel.sqlite3");
        let kernel = Kernel::open(&path).expect("owner");
        let agent = AgentId::new();
        let session = SessionId::new();
        kernel.create_agent(agent).expect("agent");
        kernel.create_session(session, agent).expect("session");
        kernel
            .submit(
                session,
                Command::new(CommandId::new(), serde_json::json!({})),
            )
            .expect("admit");
        let runtime = |fail| {
            crate::Runtime::new(
                crate::LoopBinding::new(
                    "observe",
                    "1",
                    std::sync::Arc::new(ObservingLoop {
                        path: path.clone(),
                        session,
                        fail,
                    }),
                ),
                1,
                "same-config",
                Vec::new(),
            )
            .expect("runtime")
        };
        assert!(kernel.drive(session, &runtime(true)).await.is_err());
        drop(kernel);
        let interrupted = observe_session(&path, session).expect("read with no worker");
        assert_eq!(
            interrupted.active_operation.expect("unfinished").status,
            OperationStatus::Running
        );
        let kernel = Kernel::open(&path).expect("resume owner");
        kernel
            .drive(session, &runtime(false))
            .await
            .expect("complete");
        let finished = observe_session(&path, session).expect("read completed");
        assert!(finished.active_operation.is_none());
        assert_eq!(
            finished.latest_operation.expect("completed").status,
            OperationStatus::Completed
        );
        assert_eq!(finished.event_count, 1);
    }

    #[test]
    fn observation_coexists_with_owner_and_sees_later_commits_without_reading_payloads() {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("kernel.sqlite3");
        let kernel = Kernel::open(&path).expect("owner");
        let agent = AgentId::new();
        let session = SessionId::new();
        kernel.create_agent(agent).expect("agent");
        kernel.create_session(session, agent).expect("session");
        assert_eq!(
            observe_session(&path, session)
                .expect("empty")
                .latest_operation,
            None
        );
        let admission = kernel
            .submit(
                session,
                Command::new(
                    CommandId::new(),
                    serde_json::json!({"secret": "not part of inventory"}),
                ),
            )
            .expect("admit");
        let view = observe_session(&path, session).expect("observe while owned");
        assert_eq!(view.agent_id, agent);
        assert_eq!(view.queued_operations, 1);
        assert_eq!(
            view.latest_operation.as_ref().expect("latest").operation_id,
            admission.operation_id
        );
        assert!(!format!("{view:?}").contains("secret"));
        assert!(matches!(
            Kernel::open(&path),
            Err(KernelError::AlreadyRunning { .. })
        ));
        drop(kernel);
        assert_eq!(
            observe_session(&path, session).expect("owner stopped"),
            view
        );
        let owner = Kernel::open(&path).expect("observer retains no lock");
        owner
            .submit(
                session,
                Command::new(CommandId::new(), serde_json::json!({})),
            )
            .expect("second admission");
        assert_eq!(
            observe_session(&path, session)
                .expect("new snapshot")
                .queued_operations,
            2
        );
    }

    #[test]
    fn observation_never_creates_or_migrates_storage() {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("missing.sqlite3");
        let session = SessionId::new();
        assert!(observe_session(&path, session).is_err());
        assert!(!path.exists());
        drop(Kernel::open(&path).expect("initialize"));
        let db = Connection::open(&path).expect("fixture");
        db.pragma_update(None, "user_version", 1)
            .expect("old schema");
        assert!(matches!(
            observe_session(&path, session),
            Err(KernelError::UnsupportedSchema { found: 1, .. })
        ));
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .expect("version"),
            1
        );
    }

    #[test]
    fn a_schema_three_session_is_observed_without_being_upgraded() {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("kernel.sqlite3");
        let session = SessionId::new();
        let agent = AgentId::new();
        let kernel = Kernel::open(&path).expect("initialize");
        kernel.create_agent(agent).expect("agent");
        kernel.create_session(session, agent).expect("session");
        drop(kernel);
        let db = Connection::open(&path).expect("fixture");
        db.pragma_update(None, "user_version", 3)
            .expect("schema whose observed tables are unchanged");

        assert_eq!(
            observe_session(&path, session)
                .expect("observe schema 3")
                .agent_id,
            agent
        );
        assert_eq!(
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                .expect("version"),
            3
        );
    }
}
