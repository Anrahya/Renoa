use std::path::Path;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use crate::{
    KernelError, StoreError, request_release,
    steering::STEER_REQUESTS,
    unknown_effect::{RESOLVED_UNKNOWN_BATCHES, require_resolved_table_installed},
};

pub(crate) const SCHEMA_VERSION: u32 = 8;
pub(crate) const OPERATION_STATE_VERSION: u32 = 1;

const SEMANTIC_EVENT_INDEXES: &str = "CREATE INDEX IF NOT EXISTS semantic_events_operation_sequence
        ON semantic_events(session_id, operation_id, sequence);
     CREATE INDEX IF NOT EXISTS semantic_events_kind_sequence
        ON semantic_events(session_id, kind, sequence);";

const SCHEMA: &str = "CREATE TABLE agents (
        agent_id TEXT PRIMARY KEY NOT NULL
     ) STRICT;

     CREATE TABLE sessions (
        session_id TEXT PRIMARY KEY NOT NULL,
        agent_id TEXT NOT NULL REFERENCES agents(agent_id),
        next_command_position INTEGER NOT NULL CHECK (next_command_position >= 0),
        active_operation_id TEXT,
        next_event_sequence INTEGER NOT NULL CHECK (next_event_sequence >= 0),
        FOREIGN KEY (session_id, active_operation_id)
            REFERENCES operations(session_id, operation_id)
            DEFERRABLE INITIALLY DEFERRED
     ) STRICT;

     CREATE TABLE commands (
        command_id TEXT PRIMARY KEY NOT NULL,
        session_id TEXT NOT NULL REFERENCES sessions(session_id),
        content_json TEXT NOT NULL,
        UNIQUE (session_id, command_id)
     ) STRICT;

     CREATE TABLE operations (
        operation_id TEXT PRIMARY KEY NOT NULL,
        session_id TEXT NOT NULL REFERENCES sessions(session_id),
        command_id TEXT NOT NULL UNIQUE,
        position INTEGER NOT NULL CHECK (position >= 0),
        phase TEXT NOT NULL CHECK (
            phase IN (
                'queued', 'need_decision', 'effect_intent',
                'effect_dispatched', 'outcome_unknown', 'waiting',
                'completed', 'failed', 'cancelled'
            )
        ),
        state_version INTEGER NOT NULL CHECK (state_version > 0),
        transition_version INTEGER NOT NULL CHECK (transition_version >= 0),
        manifest_json TEXT,
        checkpoint_json TEXT,
        current_effect_batch_id TEXT,
        input_effect_batch_id TEXT,
        outcome_json TEXT,
        next_effect_batch_position INTEGER NOT NULL CHECK (next_effect_batch_position >= 0),
        UNIQUE (session_id, position),
        UNIQUE (session_id, operation_id),
        FOREIGN KEY (session_id, command_id)
            REFERENCES commands(session_id, command_id),
        FOREIGN KEY (operation_id, current_effect_batch_id)
            REFERENCES effect_batches(operation_id, batch_id)
            DEFERRABLE INITIALLY DEFERRED,
        FOREIGN KEY (operation_id, input_effect_batch_id)
            REFERENCES effect_batches(operation_id, batch_id)
            DEFERRABLE INITIALLY DEFERRED
     ) STRICT;

     CREATE TABLE semantic_events (
        event_id TEXT PRIMARY KEY NOT NULL,
        session_id TEXT NOT NULL REFERENCES sessions(session_id),
        operation_id TEXT NOT NULL,
        sequence INTEGER NOT NULL CHECK (sequence >= 0),
        kind TEXT NOT NULL CHECK (length(kind) > 0),
        payload_json TEXT NOT NULL,
        UNIQUE (session_id, sequence),
        FOREIGN KEY (session_id, operation_id)
            REFERENCES operations(session_id, operation_id)
     ) STRICT;

     CREATE TABLE effect_batches (
        batch_id TEXT PRIMARY KEY NOT NULL,
        operation_id TEXT NOT NULL REFERENCES operations(operation_id),
        position INTEGER NOT NULL CHECK (position >= 0),
        UNIQUE (operation_id, position),
        UNIQUE (operation_id, batch_id)
     ) STRICT;

     CREATE TABLE effects (
        effect_id TEXT PRIMARY KEY NOT NULL,
        batch_id TEXT NOT NULL REFERENCES effect_batches(batch_id),
        position INTEGER NOT NULL CHECK (position >= 0),
        binding TEXT NOT NULL CHECK (length(binding) > 0),
        binding_revision TEXT NOT NULL CHECK (length(binding_revision) > 0),
        recovery TEXT NOT NULL CHECK (
            recovery IN ('safe_to_replay', 'never_replay')
        ),
        request_json TEXT CHECK (request_json IS NOT NULL OR status = 'settled'),
        status TEXT NOT NULL CHECK (
            status IN (
                'intent_committed', 'dispatch_started',
                'settled', 'outcome_unknown'
            )
        ),
        dispatch_count INTEGER NOT NULL CHECK (dispatch_count >= 0),
        outcome_json TEXT CHECK (outcome_json IS NULL OR status = 'settled'),
        UNIQUE (batch_id, position)
     ) STRICT;

     CREATE TABLE cancellation_requests (
        cancellation_id TEXT PRIMARY KEY NOT NULL,
        session_id TEXT NOT NULL,
        operation_id TEXT NOT NULL,
        FOREIGN KEY (session_id, operation_id)
            REFERENCES operations(session_id, operation_id)
     ) STRICT;

     CREATE INDEX cancellation_requests_operation
        ON cancellation_requests(session_id, operation_id);";

const MIGRATE_V1_TO_V2: &str = "CREATE TABLE operations_v2 (
        operation_id TEXT PRIMARY KEY NOT NULL,
        session_id TEXT NOT NULL REFERENCES sessions(session_id),
        command_id TEXT NOT NULL UNIQUE,
        position INTEGER NOT NULL CHECK (position >= 0),
        phase TEXT NOT NULL CHECK (
            phase IN (
                'queued', 'need_decision', 'effect_intent',
                'effect_dispatched', 'outcome_unknown', 'waiting',
                'completed', 'failed', 'cancelled'
            )
        ),
        state_version INTEGER NOT NULL CHECK (state_version > 0),
        transition_version INTEGER NOT NULL CHECK (transition_version >= 0),
        manifest_json TEXT,
        checkpoint_json TEXT,
        current_effect_id TEXT,
        input_effect_id TEXT,
        outcome_json TEXT,
        next_effect_position INTEGER NOT NULL CHECK (next_effect_position >= 0),
        UNIQUE (session_id, position),
        UNIQUE (session_id, operation_id),
        FOREIGN KEY (session_id, command_id)
            REFERENCES commands(session_id, command_id)
     ) STRICT;

     INSERT INTO operations_v2 (
        operation_id, session_id, command_id, position, phase, state_version,
        transition_version, manifest_json, checkpoint_json, current_effect_id,
        input_effect_id, outcome_json, next_effect_position
     ) SELECT
        operation_id, session_id, command_id, position, phase, state_version,
        transition_version, manifest_json, checkpoint_json, current_effect_id,
        input_effect_id, outcome_json, next_effect_position
     FROM operations;

     DROP TABLE operations;
     ALTER TABLE operations_v2 RENAME TO operations;

     CREATE TABLE cancellation_requests (
        cancellation_id TEXT PRIMARY KEY NOT NULL,
        session_id TEXT NOT NULL,
        operation_id TEXT NOT NULL,
        FOREIGN KEY (session_id, operation_id)
            REFERENCES operations(session_id, operation_id)
     ) STRICT;

     CREATE INDEX cancellation_requests_operation
        ON cancellation_requests(session_id, operation_id);";

const MIGRATE_V2_TO_V3: &str = "ALTER TABLE effects RENAME TO effects_v2;

     CREATE TABLE operations_v3 (
        operation_id TEXT PRIMARY KEY NOT NULL,
        session_id TEXT NOT NULL REFERENCES sessions(session_id),
        command_id TEXT NOT NULL UNIQUE,
        position INTEGER NOT NULL CHECK (position >= 0),
        phase TEXT NOT NULL CHECK (
            phase IN (
                'queued', 'need_decision', 'effect_intent',
                'effect_dispatched', 'outcome_unknown', 'waiting',
                'completed', 'failed', 'cancelled'
            )
        ),
        state_version INTEGER NOT NULL CHECK (state_version > 0),
        transition_version INTEGER NOT NULL CHECK (transition_version >= 0),
        manifest_json TEXT,
        checkpoint_json TEXT,
        current_effect_batch_id TEXT,
        input_effect_batch_id TEXT,
        outcome_json TEXT,
        next_effect_batch_position INTEGER NOT NULL CHECK (next_effect_batch_position >= 0),
        UNIQUE (session_id, position),
        UNIQUE (session_id, operation_id),
        FOREIGN KEY (session_id, command_id)
            REFERENCES commands(session_id, command_id),
        FOREIGN KEY (operation_id, current_effect_batch_id)
            REFERENCES effect_batches(operation_id, batch_id)
            DEFERRABLE INITIALLY DEFERRED,
        FOREIGN KEY (operation_id, input_effect_batch_id)
            REFERENCES effect_batches(operation_id, batch_id)
            DEFERRABLE INITIALLY DEFERRED
     ) STRICT;

     INSERT INTO operations_v3 (
        operation_id, session_id, command_id, position, phase, state_version,
        transition_version, manifest_json, checkpoint_json,
        current_effect_batch_id, input_effect_batch_id, outcome_json,
        next_effect_batch_position
     ) SELECT
        operation_id, session_id, command_id, position, phase, state_version,
        transition_version, manifest_json, checkpoint_json, current_effect_id,
        input_effect_id, outcome_json, next_effect_position
     FROM operations;

     DROP TABLE operations;
     ALTER TABLE operations_v3 RENAME TO operations;

     CREATE TABLE effect_batches (
        batch_id TEXT PRIMARY KEY NOT NULL,
        operation_id TEXT NOT NULL REFERENCES operations(operation_id),
        position INTEGER NOT NULL CHECK (position >= 0),
        UNIQUE (operation_id, position),
        UNIQUE (operation_id, batch_id)
     ) STRICT;

     INSERT INTO effect_batches (batch_id, operation_id, position)
     SELECT effect_id, operation_id, position FROM effects_v2;

     CREATE TABLE effects (
        effect_id TEXT PRIMARY KEY NOT NULL,
        batch_id TEXT NOT NULL REFERENCES effect_batches(batch_id),
        position INTEGER NOT NULL CHECK (position >= 0),
        binding TEXT NOT NULL CHECK (length(binding) > 0),
        binding_revision TEXT NOT NULL CHECK (length(binding_revision) > 0),
        recovery TEXT NOT NULL CHECK (
            recovery IN ('safe_to_replay', 'never_replay')
        ),
        request_json TEXT NOT NULL,
        status TEXT NOT NULL CHECK (
            status IN (
                'intent_committed', 'dispatch_started',
                'settled', 'outcome_unknown'
            )
        ),
        dispatch_count INTEGER NOT NULL CHECK (dispatch_count >= 0),
        outcome_json TEXT CHECK (outcome_json IS NULL OR status = 'settled'),
        UNIQUE (batch_id, position)
     ) STRICT;

     INSERT INTO effects (
        effect_id, batch_id, position, binding, binding_revision, recovery,
        request_json, status, dispatch_count, outcome_json
     ) SELECT
        effect_id, effect_id, 0, binding, binding_revision, recovery,
        request_json, status, dispatch_count, outcome_json
     FROM effects_v2;

     DROP TABLE effects_v2;";

pub(crate) fn initialize(connection: &mut Connection) -> Result<(), KernelError> {
    let version = connection
        .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
        .map_err(sqlite_error)?;
    if version > SCHEMA_VERSION {
        return Err(KernelError::UnsupportedSchema {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    if version == SCHEMA_VERSION {
        validate_current(connection)?;
        enable_wal(connection)?;
        return Ok(());
    }
    if (1..SCHEMA_VERSION).contains(&version) {
        validate_database(connection)?;
        if version == 1 {
            migrate_v1_to_v2(connection)?;
        }
        if version <= 2 {
            migrate_v2_to_v3(connection)?;
        }
        if version <= 3 {
            request_release::migrate_v3_to_v4(connection)?;
        }
        if version <= 4 {
            migrate_v4_to_v5(connection)?;
        }
        if version <= 5 {
            request_release::migrate_v5_to_v6(connection)?;
        }
        if version <= 6 {
            migrate_v6_to_v7(connection)?;
        }
        migrate_v7_to_v8(connection)?;
        validate_current(connection)?;
        enable_wal(connection)?;
        return Ok(());
    }
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sqlite_error)?;
    transaction.execute_batch(SCHEMA).map_err(sqlite_error)?;
    transaction
        .execute_batch(STEER_REQUESTS)
        .map_err(sqlite_error)?;
    transaction
        .execute_batch(RESOLVED_UNKNOWN_BATCHES)
        .map_err(sqlite_error)?;
    transaction
        .execute_batch(SEMANTIC_EVENT_INDEXES)
        .map_err(sqlite_error)?;
    request_release::install(&transaction)?;
    transaction
        .pragma_update(None, "user_version", SCHEMA_VERSION)
        .map_err(sqlite_error)?;
    transaction.commit().map_err(sqlite_error)?;
    validate_current(connection)?;
    enable_wal(connection)
}

fn enable_wal(connection: &Connection) -> Result<(), KernelError> {
    let current: String = connection
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .map_err(sqlite_error)?;
    if current.eq_ignore_ascii_case("wal") {
        return Ok(());
    }
    let switched: String = connection
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(sqlite_error)?;
    if !switched.eq_ignore_ascii_case("wal") {
        return Err(KernelError::Store(StoreError::message(
            crate::StoreErrorKind::Sqlite,
            format!("kernel database could not enable WAL journal mode (got `{switched}`)"),
        )));
    }
    Ok(())
}

/// Validates a current-schema database, including the release of finished
/// requests, which a later rebuild of `effects` or `operations` would drop.
fn validate_current(connection: &Connection) -> Result<(), KernelError> {
    validate_database(connection)?;
    request_release::require_installed(connection)?;
    require_resolved_table_installed(connection)?;
    require_semantic_event_indexes(connection)
}

fn require_semantic_event_indexes(connection: &Connection) -> Result<(), KernelError> {
    for name in [
        "semantic_events_operation_sequence",
        "semantic_events_kind_sequence",
    ] {
        let present: bool = connection
            .query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM sqlite_master
                    WHERE type = 'index' AND name = ?1
                 )",
                [name],
                |row| row.get(0),
            )
            .map_err(sqlite_error)?;
        if !present {
            return Err(KernelError::Corrupt(format!(
                "kernel database is missing required index `{name}`"
            )));
        }
    }
    Ok(())
}

/// Schema 8 adds covering indexes on `semantic_events` for operation-scoped
/// and kind-scoped reads; no existing row changes.
fn migrate_v7_to_v8(connection: &mut Connection) -> Result<(), KernelError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sqlite_error)?;
    transaction
        .execute_batch(SEMANTIC_EVENT_INDEXES)
        .map_err(sqlite_error)?;
    transaction
        .pragma_update(None, "user_version", 8_u32)
        .map_err(sqlite_error)?;
    transaction.commit().map_err(sqlite_error)
}

/// Schema 7 adds the table tracking unknown-effect batches resolved by the loop;
/// no existing row changes.
fn migrate_v6_to_v7(connection: &mut Connection) -> Result<(), KernelError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sqlite_error)?;
    transaction
        .execute_batch(RESOLVED_UNKNOWN_BATCHES)
        .map_err(sqlite_error)?;
    transaction
        .pragma_update(None, "user_version", 7_u32)
        .map_err(sqlite_error)?;
    transaction.commit().map_err(sqlite_error)
}

/// Schema 5 adds the table of steers; no existing row changes.
fn migrate_v4_to_v5(connection: &mut Connection) -> Result<(), KernelError> {
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sqlite_error)?;
    transaction
        .execute_batch(STEER_REQUESTS)
        .map_err(sqlite_error)?;
    transaction
        .pragma_update(None, "user_version", 5_u32)
        .map_err(sqlite_error)?;
    transaction.commit().map_err(sqlite_error)
}

fn migrate_v1_to_v2(connection: &mut Connection) -> Result<(), KernelError> {
    connection
        .pragma_update(None, "foreign_keys", false)
        .map_err(sqlite_error)?;
    let migration = (|| {
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        transaction
            .execute_batch(MIGRATE_V1_TO_V2)
            .map_err(sqlite_error)?;
        transaction
            .pragma_update(None, "user_version", 2_u32)
            .map_err(sqlite_error)?;
        transaction.commit().map_err(sqlite_error)
    })();
    let foreign_keys = connection
        .pragma_update(None, "foreign_keys", true)
        .map_err(sqlite_error);
    migration?;
    foreign_keys
}

fn migrate_v2_to_v3(connection: &mut Connection) -> Result<(), KernelError> {
    connection
        .pragma_update(None, "foreign_keys", false)
        .map_err(sqlite_error)?;
    let migration = (|| {
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite_error)?;
        transaction
            .execute_batch(MIGRATE_V2_TO_V3)
            .map_err(sqlite_error)?;
        transaction
            .pragma_update(None, "user_version", 3_u32)
            .map_err(sqlite_error)?;
        transaction.commit().map_err(sqlite_error)
    })();
    let foreign_keys = connection
        .pragma_update(None, "foreign_keys", true)
        .map_err(sqlite_error);
    migration?;
    foreign_keys
}

fn validate_database(connection: &Connection) -> Result<(), KernelError> {
    validate_operation_versions(connection)?;
    validate_foreign_keys(connection)
}

fn validate_operation_versions(connection: &Connection) -> Result<(), KernelError> {
    let unsupported = connection
        .query_row(
            "SELECT state_version FROM operations
             WHERE state_version != ?1 LIMIT 1",
            [i64::from(OPERATION_STATE_VERSION)],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(sqlite_error)?;
    match unsupported {
        None => Ok(()),
        Some(found) if found > i64::from(OPERATION_STATE_VERSION) => {
            Err(KernelError::UnsupportedStateVersion {
                found: u32::try_from(found).unwrap_or(u32::MAX),
                supported: OPERATION_STATE_VERSION,
            })
        }
        Some(found) => Err(KernelError::Corrupt(format!(
            "invalid operation state version {found}"
        ))),
    }
}

fn validate_foreign_keys(connection: &Connection) -> Result<(), KernelError> {
    let mut statement = connection
        .prepare("PRAGMA foreign_key_check")
        .map_err(sqlite_error)?;
    let violation = statement
        .query_row([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .optional()
        .map_err(sqlite_error)?;
    match violation {
        None => Ok(()),
        Some((table, row_id, parent, foreign_key)) => Err(KernelError::Corrupt(format!(
            "foreign-key violation in table `{table}` row {row_id:?} against `{parent}` constraint {foreign_key}"
        ))),
    }
}

pub(crate) fn open_connection(path: &Path) -> Result<Connection, KernelError> {
    let connection = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
            | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
            | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(sqlite_error)?;
    connection
        .execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA synchronous = FULL;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(sqlite_error)?;
    Ok(connection)
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the owned signature is required by Result::map_err"
)]
pub(crate) fn sqlite_error(error: rusqlite::Error) -> KernelError {
    KernelError::Store(StoreError::sqlite(error))
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the owned signature is required by Result::map_err"
)]
pub(crate) fn json_error(error: serde_json::Error) -> KernelError {
    KernelError::Corrupt(format!("invalid JSON: {error}"))
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::{initialize, open_connection};
    use crate::{
        AgentId, Command, CommandId, EffectBatchId, EffectId, EffectOutcome, EffectStatus, Kernel,
        SessionId,
    };

    #[test]
    fn actual_connections_use_required_durability_settings() {
        let directory = tempdir().expect("temporary directory");
        let database = directory.path().join("kernel.sqlite3");
        let mut connection = open_connection(&database).expect("open connection");
        initialize(&mut connection).expect("initialize schema");

        assert_eq!(pragma_integer(&connection, "foreign_keys"), 1);
        assert_eq!(pragma_text(&connection, "journal_mode"), "wal");
        assert_eq!(pragma_integer(&connection, "synchronous"), 2);
        assert_eq!(pragma_integer(&connection, "busy_timeout"), 5_000);
        assert_eq!(pragma_integer(&connection, "user_version"), 8);
    }

    #[test]
    fn effect_batch_pointers_cannot_cross_operation_ownership() {
        let directory = tempdir().expect("temporary directory");
        let database = directory.path().join("kernel.sqlite3");
        let kernel = Kernel::open(&database).expect("create current database");
        let agent_id = AgentId::new();
        let session_id = SessionId::new();
        kernel.create_agent(agent_id).expect("create agent");
        kernel
            .create_session(session_id, agent_id)
            .expect("create session");
        let first = kernel
            .submit(
                session_id,
                Command::new(CommandId::new(), serde_json::json!({"input": "first"})),
            )
            .expect("submit first command");
        let second = kernel
            .submit(
                session_id,
                Command::new(CommandId::new(), serde_json::json!({"input": "second"})),
            )
            .expect("submit second command");
        drop(kernel);

        let connection = open_connection(&database).expect("open database");
        let batch_id = EffectBatchId::new();
        connection
            .execute(
                "INSERT INTO effect_batches (batch_id, operation_id, position)
                 VALUES (?1, ?2, 0)",
                rusqlite::params![batch_id.to_string(), first.operation_id.to_string()],
            )
            .expect("insert first operation batch");
        let error = connection
            .execute(
                "UPDATE operations SET current_effect_batch_id = ?2
                 WHERE operation_id = ?1",
                rusqlite::params![second.operation_id.to_string(), batch_id.to_string()],
            )
            .expect_err("another operation cannot adopt the batch");
        assert_eq!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::ConstraintViolation)
        );
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "the historical schema fixture is declarative test data"
    )]
    fn version_one_data_migrates_with_its_cross_record_ownership_intact() {
        let directory = tempdir().expect("temporary directory");
        let database = directory.path().join("kernel.sqlite3");
        let kernel = Kernel::open(&database).expect("create current database");
        let agent_id = AgentId::new();
        let session_id = SessionId::new();
        kernel.create_agent(agent_id).expect("create agent");
        kernel
            .create_session(session_id, agent_id)
            .expect("create session");
        let admission = kernel
            .submit(
                session_id,
                Command::new(CommandId::new(), serde_json::json!({ "input": "saved" })),
            )
            .expect("submit command");
        drop(kernel);

        let connection = open_connection(&database).expect("open fixture database");
        connection
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 DROP TABLE resolved_unknown_batches;
                 DROP TABLE steer_requests;
                 DROP TRIGGER release_finished_effect_payloads;
                 DROP VIEW finished_effect_payloads;
                 DROP INDEX operations_unfinished;
                 DROP INDEX operations_queued;
                 DROP TABLE effects;
                 DROP TABLE effect_batches;
                 CREATE TABLE operations_v1 (
                    operation_id TEXT PRIMARY KEY NOT NULL,
                    session_id TEXT NOT NULL REFERENCES sessions(session_id),
                    command_id TEXT NOT NULL UNIQUE,
                    position INTEGER NOT NULL CHECK (position >= 0),
                    phase TEXT NOT NULL CHECK (
                        phase IN (
                            'queued', 'need_decision', 'effect_intent',
                            'effect_dispatched', 'outcome_unknown', 'waiting',
                            'completed', 'failed', 'cancelled'
                        )
                    ),
                    state_version INTEGER NOT NULL CHECK (state_version > 0),
                    transition_version INTEGER NOT NULL CHECK (transition_version >= 0),
                    manifest_json TEXT,
                    checkpoint_json TEXT,
                    current_effect_id TEXT,
                    input_effect_id TEXT,
                    outcome_json TEXT,
                    next_effect_position INTEGER NOT NULL CHECK (next_effect_position >= 0),
                    UNIQUE (session_id, position),
                    UNIQUE (session_id, operation_id),
                    FOREIGN KEY (session_id, command_id)
                        REFERENCES commands(session_id, command_id)
                 ) STRICT;
                 INSERT INTO operations_v1 (
                    operation_id, session_id, command_id, position, phase,
                    state_version, transition_version, manifest_json, checkpoint_json,
                    current_effect_id, input_effect_id, outcome_json, next_effect_position
                 ) SELECT
                    operation_id, session_id, command_id, position, phase,
                    state_version, transition_version, manifest_json, checkpoint_json,
                    current_effect_batch_id, input_effect_batch_id, outcome_json,
                    next_effect_batch_position
                 FROM operations;
                 DROP TABLE operations;
                 ALTER TABLE operations_v1 RENAME TO operations;
                 CREATE TABLE effects (
                    effect_id TEXT PRIMARY KEY NOT NULL,
                    operation_id TEXT NOT NULL REFERENCES operations(operation_id),
                    position INTEGER NOT NULL CHECK (position >= 0),
                    binding TEXT NOT NULL CHECK (length(binding) > 0),
                    binding_revision TEXT NOT NULL CHECK (length(binding_revision) > 0),
                    recovery TEXT NOT NULL CHECK (
                        recovery IN ('safe_to_replay', 'never_replay')
                    ),
                    request_json TEXT NOT NULL,
                    status TEXT NOT NULL CHECK (
                        status IN (
                            'intent_committed', 'dispatch_started',
                            'settled', 'outcome_unknown'
                        )
                    ),
                    dispatch_count INTEGER NOT NULL CHECK (dispatch_count >= 0),
                    outcome_json TEXT,
                    UNIQUE (operation_id, position),
                    CHECK ((status = 'settled') = (outcome_json IS NOT NULL))
                 ) STRICT;
                 DROP TABLE cancellation_requests;
                 PRAGMA foreign_keys = ON;
                 PRAGMA user_version = 1;",
            )
            .expect("represent version one schema");
        drop(connection);

        let migrated = Kernel::open(&database).expect("migrate version one database");
        let snapshot = migrated.inspect(session_id).expect("inspect migrated data");
        assert_eq!(snapshot.operations[0].operation_id, admission.operation_id);
        drop(migrated);

        let connection = open_connection(&database).expect("inspect migration");
        assert_eq!(pragma_integer(&connection, "user_version"), 8);
        let cancellation_table: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema
                 WHERE type = 'table' AND name = 'cancellation_requests'",
                [],
                |row| row.get(0),
            )
            .expect("inspect cancellation table");
        assert_eq!(cancellation_table, 1);
        let violations: i64 = connection
            .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .expect("check migrated foreign keys");
        assert_eq!(violations, 0);
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "the historical schema fixture is declarative test data"
    )]
    fn version_two_singleton_effect_migrates_without_losing_its_identity_or_outcome() {
        let directory = tempdir().expect("temporary directory");
        let database = directory.path().join("kernel.sqlite3");
        let kernel = Kernel::open(&database).expect("create current database");
        let agent_id = AgentId::new();
        let session_id = SessionId::new();
        kernel.create_agent(agent_id).expect("create agent");
        kernel
            .create_session(session_id, agent_id)
            .expect("create session");
        let admission = kernel
            .submit(
                session_id,
                Command::new(CommandId::new(), serde_json::json!({"input": "saved"})),
            )
            .expect("submit command");
        drop(kernel);

        let connection = open_connection(&database).expect("open fixture database");
        let current_batch_id = EffectBatchId::new();
        let effect_id = EffectId::new();
        let outcome = EffectOutcome::Success(serde_json::json!({"result": "preserved"}));
        connection
            .execute(
                "INSERT INTO effect_batches (batch_id, operation_id, position)
                 VALUES (?1, ?2, 0)",
                rusqlite::params![
                    current_batch_id.to_string(),
                    admission.operation_id.to_string()
                ],
            )
            .expect("seed current batch");
        connection
            .execute(
                "INSERT INTO effects (
                    effect_id, batch_id, position, binding, binding_revision,
                    recovery, request_json, status, dispatch_count, outcome_json
                 ) VALUES (?1, ?2, 0, 'external', '1', 'safe_to_replay',
                           ?3, 'settled', 1, ?4)",
                rusqlite::params![
                    effect_id.to_string(),
                    current_batch_id.to_string(),
                    serde_json::json!({"request": "preserved"}).to_string(),
                    serde_json::to_string(&outcome).expect("encode outcome"),
                ],
            )
            .expect("seed current effect");
        connection
            .execute(
                "UPDATE operations SET next_effect_batch_position = 1
                 WHERE operation_id = ?1",
                [admission.operation_id.to_string()],
            )
            .expect("seed operation effect position");
        connection
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 DROP TABLE resolved_unknown_batches;
                 DROP TABLE steer_requests;
                 DROP TRIGGER release_finished_effect_payloads;
                 DROP VIEW finished_effect_payloads;
                 DROP INDEX operations_unfinished;
                 DROP INDEX operations_queued;
                 ALTER TABLE effects RENAME TO effects_v3;
                 CREATE TABLE effects_v2 (
                    effect_id TEXT PRIMARY KEY NOT NULL,
                    operation_id TEXT NOT NULL REFERENCES operations(operation_id),
                    position INTEGER NOT NULL CHECK (position >= 0),
                    binding TEXT NOT NULL CHECK (length(binding) > 0),
                    binding_revision TEXT NOT NULL CHECK (length(binding_revision) > 0),
                    recovery TEXT NOT NULL CHECK (
                        recovery IN ('safe_to_replay', 'never_replay')
                    ),
                    request_json TEXT NOT NULL,
                    status TEXT NOT NULL CHECK (
                        status IN (
                            'intent_committed', 'dispatch_started',
                            'settled', 'outcome_unknown'
                        )
                    ),
                    dispatch_count INTEGER NOT NULL CHECK (dispatch_count >= 0),
                    outcome_json TEXT,
                    UNIQUE (operation_id, position),
                    CHECK ((status = 'settled') = (outcome_json IS NOT NULL))
                 ) STRICT;
                 INSERT INTO effects_v2 (
                    effect_id, operation_id, position, binding, binding_revision,
                    recovery, request_json, status, dispatch_count, outcome_json
                 ) SELECT
                    e.effect_id, b.operation_id, b.position, e.binding,
                    e.binding_revision, e.recovery, e.request_json, e.status,
                    e.dispatch_count, e.outcome_json
                 FROM effects_v3 AS e
                 JOIN effect_batches AS b ON b.batch_id = e.batch_id;
                 DROP TABLE effects_v3;
                 DROP TABLE effect_batches;
                 CREATE TABLE operations_v2 (
                    operation_id TEXT PRIMARY KEY NOT NULL,
                    session_id TEXT NOT NULL REFERENCES sessions(session_id),
                    command_id TEXT NOT NULL UNIQUE,
                    position INTEGER NOT NULL CHECK (position >= 0),
                    phase TEXT NOT NULL CHECK (
                        phase IN (
                            'queued', 'need_decision', 'effect_intent',
                            'effect_dispatched', 'outcome_unknown', 'waiting',
                            'completed', 'failed', 'cancelled'
                        )
                    ),
                    state_version INTEGER NOT NULL CHECK (state_version > 0),
                    transition_version INTEGER NOT NULL CHECK (transition_version >= 0),
                    manifest_json TEXT,
                    checkpoint_json TEXT,
                    current_effect_id TEXT,
                    input_effect_id TEXT,
                    outcome_json TEXT,
                    next_effect_position INTEGER NOT NULL CHECK (next_effect_position >= 0),
                    UNIQUE (session_id, position),
                    UNIQUE (session_id, operation_id),
                    FOREIGN KEY (session_id, command_id)
                        REFERENCES commands(session_id, command_id)
                 ) STRICT;
                 INSERT INTO operations_v2 (
                    operation_id, session_id, command_id, position, phase,
                    state_version, transition_version, manifest_json, checkpoint_json,
                    current_effect_id, input_effect_id, outcome_json,
                    next_effect_position
                 ) SELECT
                    operation_id, session_id, command_id, position, phase,
                    state_version, transition_version, manifest_json, checkpoint_json,
                    NULL, NULL, outcome_json, next_effect_batch_position
                 FROM operations;
                 DROP TABLE operations;
                 ALTER TABLE operations_v2 RENAME TO operations;
                 ALTER TABLE effects_v2 RENAME TO effects;
                 PRAGMA user_version = 2;
                 PRAGMA foreign_keys = ON;",
            )
            .expect("represent version two schema");
        drop(connection);

        let migrated = Kernel::open(&database).expect("migrate version two database");
        let snapshot = migrated
            .inspect(session_id)
            .expect("inspect migrated effect");
        let batch = &snapshot.operations[0].effect_batches[0];
        assert_eq!(batch.batch_id.to_string(), effect_id.to_string());
        assert_eq!(batch.position, 0);
        assert_eq!(batch.effects.len(), 1);
        assert_eq!(batch.effects[0].effect_id, effect_id);
        assert_eq!(batch.effects[0].position, 0);
        assert_eq!(batch.effects[0].status, EffectStatus::Settled);
        assert_eq!(batch.effects[0].dispatch_count, 1);
        assert_eq!(batch.effects[0].outcome, Some(outcome));
    }

    #[test]
    fn schema_six_migrates_to_seven_installing_resolved_unknown_batches() {
        let directory = tempdir().expect("temporary directory");
        let database = directory.path().join("kernel.sqlite3");
        let kernel = Kernel::open(&database).expect("create current database");
        drop(kernel);

        let connection = open_connection(&database).expect("open raw db");
        connection
            .execute_batch(
                "DROP TABLE resolved_unknown_batches;
                 PRAGMA user_version = 6;",
            )
            .expect("represent schema 6");
        drop(connection);

        let migrated = Kernel::open(&database).expect("upgrade schema 6 to 7");
        drop(migrated);
        let connection = open_connection(&database).expect("reopen migrated db");
        assert_eq!(pragma_integer(&connection, "user_version"), 8);
        let table_exists: i64 = connection
            .query_row(
                "SELECT count(*) FROM sqlite_master
                 WHERE type = 'table' AND name = 'resolved_unknown_batches'",
                [],
                |row| row.get(0),
            )
            .expect("check table");
        assert_eq!(table_exists, 1);
    }

    #[test]
    fn schema_seven_migrates_to_eight_and_uses_semantic_event_indexes() {
        let directory = tempdir().expect("temporary directory");
        let database = directory.path().join("kernel.sqlite3");
        let kernel = Kernel::open(&database).expect("create current database");
        drop(kernel);

        let connection = open_connection(&database).expect("open raw db");
        connection
            .execute_batch(
                "DROP INDEX semantic_events_operation_sequence;
                 DROP INDEX semantic_events_kind_sequence;
                 PRAGMA user_version = 7;",
            )
            .expect("represent schema 7");
        drop(connection);

        let migrated = Kernel::open(&database).expect("upgrade schema 7 to 8");
        drop(migrated);
        let connection = open_connection(&database).expect("reopen migrated db");
        assert_eq!(pragma_integer(&connection, "user_version"), 8);
        let op_plan: String = connection
            .query_row(
                "EXPLAIN QUERY PLAN
                 SELECT MIN(sequence) FROM semantic_events
                 WHERE session_id = 's' AND operation_id = 'o'",
                [],
                |row| row.get(3),
            )
            .expect("explain op query");
        assert!(
            op_plan.contains("semantic_events_operation_sequence"),
            "expected operation covering index, got: {op_plan}"
        );
        let kind_plan: String = connection
            .query_row(
                "EXPLAIN QUERY PLAN
                 SELECT sequence, payload_json FROM semantic_events
                 WHERE session_id = 's' AND kind = 'k'
                 ORDER BY sequence DESC LIMIT 2",
                [],
                |row| row.get(3),
            )
            .expect("explain kind query");
        assert!(
            kind_plan.contains("semantic_events_kind_sequence"),
            "expected kind index, got: {kind_plan}"
        );
    }

    #[test]
    fn schema_eight_fails_closed_when_semantic_event_index_is_missing() {
        let directory = tempdir().expect("temporary directory");
        let database = directory.path().join("kernel.sqlite3");
        let kernel = Kernel::open(&database).expect("create current database");
        drop(kernel);

        let connection = open_connection(&database).expect("open raw db");
        connection
            .execute_batch("DROP INDEX semantic_events_kind_sequence;")
            .expect("drop required index");
        drop(connection);

        assert!(matches!(
            Kernel::open(&database),
            Err(crate::KernelError::Corrupt(_))
        ));
    }

    fn pragma_integer(connection: &rusqlite::Connection, name: &str) -> i64 {
        connection
            .pragma_query_value(None, name, |row| row.get(0))
            .expect("integer pragma")
    }

    fn pragma_text(connection: &rusqlite::Connection, name: &str) -> String {
        connection
            .pragma_query_value(None, name, |row| row.get(0))
            .expect("text pragma")
    }
}
