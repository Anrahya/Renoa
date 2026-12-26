#[cfg(test)]
use std::path::Path;

use rusqlite::{Connection, TransactionBehavior, params};

use crate::{
    ControlError,
    control_migrations::{
        add_execution_command_causation, migrate_v3_execution_events, remove_harness_configuration,
    },
};

const SCHEMA_VERSION: i64 = 20;

pub(crate) fn initialize(connection: &mut Connection) -> Result<(), ControlError> {
    let version = connection
        .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
        .map_err(sqlite_error)?;
    if version > SCHEMA_VERSION {
        return Err(ControlError::store(format!(
            "control database schema version {version} is newer than supported version {SCHEMA_VERSION}"
        )));
    }
    if legacy_tasks_lack_owner(connection)? {
        return Err(ControlError::store(
            "control database predates task ownership and cannot be opened safely",
        ));
    }
    if version == 3 {
        migrate_v3_execution_events(connection)?;
    }
    if (1..=4).contains(&version) {
        remove_harness_configuration(connection)?;
    }
    if (1..=5).contains(&version) {
        add_execution_command_causation(connection)?;
    }
    create_continuity_schema(connection)?;
    migrate_v19_continuity(connection, version)?;
    crate::device_store::create_schema(connection)?;
    crate::node_ownership::create_schema(connection)?;
    if (1..=11).contains(&version) {
        crate::node_ownership::adopt_task_owners(connection)?;
    }
    create_browser_identity_schema(connection)?;
    crate::browser_session_schema::initialize(connection)?;
    create_oauth_relay_schema(connection)?;
    create_credential_relay_schema(connection)?;
    create_push_schema(connection)?;
    add_push_rings(connection)?;
    crate::setup_notices::create_schema(connection)?;
    crate::share_links::create_schema(connection)?;
    crate::device_requests::create_schema(connection)?;
    crate::device_pairings::create_schema(connection)?;
    connection
        .execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))
        .map_err(sqlite_error)
}

/// Push wake-ups. A device holds at most one token and a token belongs to one
/// device; `principal_id` is the device's principal, copied at registration.
/// A principal holds one wake row, whose `generation` grows with every record
/// that wakes; a wake is owed while `settled` is below it. The row is kept
/// once settled, so a generation never restarts and the dispatcher settles
/// only what it sent. `ring_generation` is the generation of the latest wake a
/// node asked to ring with, so a ring is owed while `settled` is below it.
/// `push_wake_requests` holds the wake ids nodes asked for in the last day,
/// so a repeated request records nothing.
fn create_push_schema(connection: &Connection) -> Result<(), ControlError> {
    connection
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS push_tokens (
                device_id TEXT PRIMARY KEY REFERENCES devices(device_id),
                principal_id TEXT NOT NULL,
                provider TEXT NOT NULL CHECK (provider IN ('fcm')),
                token TEXT NOT NULL UNIQUE CHECK (length(token) BETWEEN 1 AND 4096)
            );

            CREATE INDEX IF NOT EXISTS push_tokens_principal
                ON push_tokens(principal_id);

            CREATE TABLE IF NOT EXISTS push_wakes (
                principal_id TEXT PRIMARY KEY,
                generation INTEGER NOT NULL CHECK (generation >= 1),
                settled INTEGER NOT NULL DEFAULT 0
                    CHECK (settled >= 0 AND settled <= generation),
                ring_generation INTEGER NOT NULL DEFAULT 0
                    CHECK (ring_generation >= 0 AND ring_generation <= generation)
            );

            CREATE TABLE IF NOT EXISTS push_wake_requests (
                principal_id TEXT NOT NULL,
                wake_id TEXT NOT NULL,
                received_at_ms INTEGER NOT NULL,
                PRIMARY KEY (principal_id, wake_id)
            );",
        )
        .map_err(sqlite_error)
}

/// Schema 15: a schema 14 wake row learns which generation rings. Every stored
/// row rings at none, so the upgrade rings no phone. A table that has the
/// column already is left alone, so a start that stopped before stamping the
/// version upgrades again.
fn add_push_rings(connection: &Connection) -> Result<(), ControlError> {
    let present: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('push_wakes')
                WHERE name = 'ring_generation')",
            [],
            |row| row.get(0),
        )
        .map_err(sqlite_error)?;
    if present {
        return Ok(());
    }
    connection
        .execute_batch(
            "ALTER TABLE push_wakes ADD COLUMN ring_generation INTEGER NOT NULL DEFAULT 0
                CHECK (ring_generation >= 0 AND ring_generation <= generation);",
        )
        .map_err(sqlite_error)
}

fn create_credential_relay_schema(connection: &Connection) -> Result<(), ControlError> {
    connection
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS credential_relays (
                relay_id TEXT PRIMARY KEY,
                device_id TEXT NOT NULL REFERENCES devices(device_id),
                credential_id TEXT NOT NULL,
                kind TEXT NOT NULL CHECK(kind IN ('api_token', 'oauth_client')),
                capability_digest TEXT NOT NULL CHECK (
                    length(capability_digest) = 64
                    AND capability_digest NOT GLOB '*[^0-9a-f]*'
                ),
                phase TEXT NOT NULL CHECK (
                    phase IN ('pending', 'submitted', 'acknowledged')
                ),
                nonce TEXT,
                ciphertext TEXT,
                result_digest BLOB CHECK (
                    result_digest IS NULL OR length(result_digest) = 32
                ),
                created_at_ms INTEGER NOT NULL,
                expires_at_ms INTEGER NOT NULL CHECK(expires_at_ms > created_at_ms),
                CHECK (
                    (phase = 'pending'
                     AND nonce IS NULL
                     AND ciphertext IS NULL
                     AND result_digest IS NULL)
                    OR
                    (phase = 'submitted'
                     AND length(nonce) = 24
                     AND length(ciphertext) BETWEEN 34 AND 131104
                     AND length(result_digest) = 32)
                    OR
                    (phase = 'acknowledged'
                     AND nonce IS NULL
                     AND ciphertext IS NULL
                     AND length(result_digest) = 32)
                )
            );

            CREATE INDEX IF NOT EXISTS credential_relays_device_expiry
                ON credential_relays(device_id, expires_at_ms);",
        )
        .map_err(sqlite_error)
}

fn create_oauth_relay_schema(connection: &Connection) -> Result<(), ControlError> {
    connection
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS oauth_callback_relays (
                relay_id TEXT PRIMARY KEY,
                device_id TEXT NOT NULL REFERENCES devices(device_id),
                state_digest TEXT NOT NULL UNIQUE CHECK (
                    length(state_digest) = 64
                    AND state_digest NOT GLOB '*[^0-9a-f]*'
                ),
                phase TEXT NOT NULL CHECK (
                    phase IN ('pending', 'authorized', 'rejected', 'acknowledged')
                ),
                result_kind TEXT CHECK (
                    result_kind IS NULL OR result_kind IN ('authorized', 'rejected')
                ),
                authorization_code TEXT,
                issuer TEXT,
                oauth_error TEXT,
                result_digest BLOB CHECK (
                    result_digest IS NULL OR length(result_digest) = 32
                ),
                created_at_ms INTEGER NOT NULL,
                expires_at_ms INTEGER NOT NULL CHECK (expires_at_ms > created_at_ms),
                CHECK (
                    (phase = 'pending'
                     AND result_kind IS NULL
                     AND authorization_code IS NULL
                     AND issuer IS NULL
                     AND oauth_error IS NULL
                     AND result_digest IS NULL)
                    OR
                    (phase = 'authorized'
                     AND result_kind = 'authorized'
                     AND length(authorization_code) BETWEEN 1 AND 16384
                     AND oauth_error IS NULL
                     AND length(result_digest) = 32)
                    OR
                    (phase = 'rejected'
                     AND result_kind = 'rejected'
                     AND authorization_code IS NULL
                     AND issuer IS NULL
                     AND length(oauth_error) BETWEEN 1 AND 128
                     AND length(result_digest) = 32)
                    OR
                    (phase = 'acknowledged'
                     AND result_kind IN ('authorized', 'rejected')
                     AND authorization_code IS NULL
                     AND issuer IS NULL
                     AND oauth_error IS NULL
                     AND length(result_digest) = 32)
                )
            );

            CREATE INDEX IF NOT EXISTS oauth_callback_relays_device_expiry
                ON oauth_callback_relays(device_id, expires_at_ms);",
        )
        .map_err(sqlite_error)
}

fn create_continuity_schema(connection: &Connection) -> Result<(), ControlError> {
    connection
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS devices (
                device_id TEXT PRIMARY KEY,
                credential_hash BLOB NOT NULL UNIQUE CHECK(length(credential_hash) = 32),
                peer_json TEXT NOT NULL,
                revoked INTEGER NOT NULL DEFAULT 0 CHECK(revoked IN (0, 1))
            );

            CREATE TABLE IF NOT EXISTS enrollments (
                token_hash BLOB PRIMARY KEY CHECK(length(token_hash) = 32),
                peer_json TEXT NOT NULL,
                expires_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS tasks (
                task_id TEXT PRIMARY KEY,
                principal_id TEXT NOT NULL,
                node_id TEXT NOT NULL,
                target_json TEXT NOT NULL,
                next_sequence INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS commands (
                command_id TEXT PRIMARY KEY,
                task_id TEXT NOT NULL REFERENCES tasks(task_id),
                command_json TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS task_events (
                event_id TEXT PRIMARY KEY,
                task_id TEXT NOT NULL REFERENCES tasks(task_id),
                sequence INTEGER NOT NULL,
                source_id TEXT NOT NULL UNIQUE,
                kind_json TEXT NOT NULL,
                UNIQUE(task_id, sequence)
            );

            CREATE TABLE IF NOT EXISTS pending_executions (
                command_id TEXT PRIMARY KEY REFERENCES commands(command_id) ON DELETE CASCADE,
                task_sequence INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS execution_event_streams (
                command_id TEXT PRIMARY KEY REFERENCES commands(command_id) ON DELETE CASCADE,
                execution_id TEXT NOT NULL UNIQUE,
                next_sequence INTEGER NOT NULL CHECK(next_sequence >= 0),
                terminal INTEGER NOT NULL CHECK(terminal IN (0, 1)),
                terminal_status TEXT CHECK (
                    terminal_status IS NULL OR terminal_status IN ('idle', 'failed')
                )
            );

            -- A surface's request to stop one command. `delivered` turns on when
            -- the command's node acknowledges that it durably recorded the stop.
            CREATE TABLE IF NOT EXISTS stop_requests (
                command_id TEXT PRIMARY KEY REFERENCES commands(command_id) ON DELETE CASCADE,
                delivered INTEGER NOT NULL DEFAULT 0 CHECK(delivered IN (0, 1))
            );

            CREATE INDEX IF NOT EXISTS tasks_principal
                ON tasks(principal_id, task_id);

            CREATE INDEX IF NOT EXISTS commands_task
                ON commands(task_id);",
        )
        .map_err(sqlite_error)
}

fn create_browser_identity_schema(connection: &Connection) -> Result<(), ControlError> {
    connection
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS passkey_bootstraps (
                token_hash BLOB PRIMARY KEY CHECK(length(token_hash) = 32),
                principal_id TEXT NOT NULL,
                expires_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS passkey_registration_ceremonies (
                ceremony_id TEXT PRIMARY KEY,
                principal_id TEXT NOT NULL,
                surface TEXT NOT NULL,
                state_json TEXT NOT NULL,
                expires_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS passkeys (
                credential_id BLOB PRIMARY KEY,
                principal_id TEXT NOT NULL,
                passkey_json TEXT NOT NULL,
                authentication_counter INTEGER NOT NULL DEFAULT 0
                    CHECK(authentication_counter >= 0),
                created_at_ms INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS passkeys_principal
                ON passkeys(principal_id);

            CREATE TABLE IF NOT EXISTS passkey_authentication_ceremonies (
                ceremony_id TEXT PRIMARY KEY,
                principal_id TEXT NOT NULL,
                surface TEXT NOT NULL,
                state_json TEXT NOT NULL,
                expires_at_ms INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS browser_connection_tickets (
                ticket_hash BLOB PRIMARY KEY CHECK(length(ticket_hash) = 32),
                principal_id TEXT NOT NULL,
                surface TEXT NOT NULL,
                expires_at_ms INTEGER NOT NULL
            );",
        )
        .map_err(sqlite_error)
}

fn legacy_tasks_lack_owner(connection: &Connection) -> Result<bool, ControlError> {
    let tasks_exist = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
            ["tasks"],
            |row| row.get::<_, bool>(0),
        )
        .map_err(sqlite_error)?;
    if !tasks_exist {
        return Ok(false);
    }
    let mut statement = connection
        .prepare("PRAGMA table_info(tasks)")
        .map_err(sqlite_error)?;
    let names = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(sqlite_error)?;
    for name in names {
        if name.map_err(sqlite_error)? == "principal_id" {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Schema 19: drops the redundant `task_events_task_sequence` index (covered by
/// `UNIQUE(task_id, sequence)`), stores each settled execution's terminal
/// status on `execution_event_streams`, backfills existing settled streams once
/// from `task_events`, and exposes `terminal_status` through `command_states`.
fn migrate_v19_continuity(connection: &mut Connection, version: i64) -> Result<(), ControlError> {
    if version >= 19 {
        return Ok(());
    }
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sqlite_error)?;
    transaction
        .execute_batch("DROP INDEX IF EXISTS task_events_task_sequence;")
        .map_err(sqlite_error)?;
    let has_terminal_status: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('execution_event_streams')
                WHERE name = 'terminal_status')",
            [],
            |row| row.get(0),
        )
        .map_err(sqlite_error)?;
    if !has_terminal_status {
        transaction
            .execute_batch(
                "ALTER TABLE execution_event_streams ADD COLUMN terminal_status TEXT
                 CHECK (terminal_status IS NULL OR terminal_status IN ('idle', 'failed'));",
            )
            .map_err(sqlite_error)?;
    }
    let pending_backfill: Vec<(String, String)> = {
        let mut statement = transaction
            .prepare(
                "SELECT s.command_id, c.task_id
                 FROM execution_event_streams s
                 JOIN commands c ON c.command_id = s.command_id
                 WHERE s.terminal = 1 AND s.terminal_status IS NULL",
            )
            .map_err(sqlite_error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sqlite_error)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sqlite_error)?
    };
    for (command_id_raw, task_id_raw) in pending_backfill {
        let command_id = renoa_protocol::CommandId::from_uuid(
            command_id_raw.parse().map_err(crate::store::id_error)?,
        );
        let task_id =
            crate::TaskId::from_uuid(task_id_raw.parse().map_err(crate::store::id_error)?);
        let terminal = crate::task_status::terminal_of(&transaction, task_id, command_id)?;
        let status = crate::task_status::TerminalStatus::from_terminal(&terminal).as_str();
        transaction
            .execute(
                "UPDATE execution_event_streams SET terminal_status = ?2 WHERE command_id = ?1",
                params![command_id_raw, status],
            )
            .map_err(sqlite_error)?;
    }
    // The one place that decides whether a command has settled and its terminal
    // status: its execution stream reached a terminal record.
    transaction
        .execute_batch(
            "DROP VIEW IF EXISTS command_states;
             CREATE VIEW command_states AS
                 SELECT commands.rowid AS ordinal,
                        commands.command_id AS command_id,
                        commands.task_id AS task_id,
                        COALESCE(execution_event_streams.terminal, 0) AS settled,
                        execution_event_streams.terminal_status AS terminal_status
                 FROM commands
                 LEFT JOIN execution_event_streams USING (command_id);",
        )
        .map_err(sqlite_error)?;
    transaction.commit().map_err(sqlite_error)
}

#[cfg(test)]
pub(crate) fn open_connection(path: &Path) -> Result<Connection, ControlError> {
    let connection = Connection::open(path).map_err(sqlite_error)?;
    connection
        .execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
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
fn sqlite_error(error: rusqlite::Error) -> ControlError {
    ControlError::store(format!("SQLite error: {error}"))
}
