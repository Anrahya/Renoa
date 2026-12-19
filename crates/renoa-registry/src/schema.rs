use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

use renoa_registry_protocol::RegistryId;
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, TransactionBehavior, params};

use crate::store::RegistryError;

const SCHEMA_VERSION: u32 = 1;
const SCHEMA: &str = "
    CREATE TABLE registry_metadata (
        singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
        schema_version INTEGER NOT NULL CHECK (schema_version = 1),
        registry_id TEXT NOT NULL CHECK (length(registry_id) = 36)
    ) STRICT;

    CREATE TABLE packages (
        package_digest TEXT PRIMARY KEY CHECK (length(package_digest) = 64),
        archive_digest TEXT NOT NULL CHECK (length(archive_digest) = 64),
        archive_bytes INTEGER NOT NULL CHECK (archive_bytes > 0),
        revision INTEGER NOT NULL UNIQUE CHECK (revision > 0)
    ) STRICT;
";

pub(crate) fn initialize(path: &Path) -> Result<(Connection, RegistryId), RegistryError> {
    let mut connection = open(path)?;
    restrict_database_permissions(path)?;
    enable_wal(&connection)?;
    restrict_database_permissions(path)?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version =
        transaction.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?;
    match version {
        0 => {
            let registry_id = RegistryId::new();
            transaction.execute_batch(SCHEMA)?;
            transaction.execute(
                "INSERT INTO registry_metadata(singleton, schema_version, registry_id)
                 VALUES (1, ?1, ?2)",
                params![SCHEMA_VERSION, registry_id.to_string()],
            )?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            transaction.commit()?;
            verify(&connection, registry_id)?;
            restrict_database_permissions(path)?;
            Ok((connection, registry_id))
        }
        SCHEMA_VERSION => {
            let registry_id = read_identity(&transaction)?;
            transaction.commit()?;
            verify(&connection, registry_id)?;
            restrict_database_permissions(path)?;
            Ok((connection, registry_id))
        }
        found => Err(RegistryError::InvalidState(format!(
            "registry schema {found} is unsupported; expected {SCHEMA_VERSION}"
        ))),
    }
}

pub(crate) fn open_reader(path: &Path) -> Result<Connection, RegistryError> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.busy_timeout(Duration::from_secs(5))?;
    connection.execute_batch("PRAGMA query_only = ON;")?;
    Ok(connection)
}

fn enable_wal(connection: &Connection) -> Result<(), RegistryError> {
    let current: String = connection.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
    if current.eq_ignore_ascii_case("wal") {
        return Ok(());
    }
    let switched: String =
        connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if !switched.eq_ignore_ascii_case("wal") {
        return Err(RegistryError::InvalidState(format!(
            "registry database could not enable WAL journal mode (got `{switched}`)"
        )));
    }
    Ok(())
}

fn open(path: &Path) -> Result<Connection, RegistryError> {
    let connection = Connection::open(path)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    connection.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA synchronous = FULL;",
    )?;
    Ok(connection)
}

fn read_identity(connection: &Connection) -> Result<RegistryId, RegistryError> {
    let identity = connection
        .query_row(
            "SELECT registry_id FROM registry_metadata WHERE singleton = 1",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .ok_or_else(|| RegistryError::InvalidState("registry metadata is missing".to_owned()))?;
    identity.parse().map_err(|error| {
        RegistryError::InvalidState(format!("registry identity is invalid: {error}"))
    })
}

fn verify(connection: &Connection, expected_id: RegistryId) -> Result<(), RegistryError> {
    let version =
        connection.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?;
    if version != SCHEMA_VERSION || read_identity(connection)? != expected_id {
        return Err(RegistryError::InvalidState(
            "registry metadata is missing or incompatible".to_owned(),
        ));
    }
    let integrity =
        connection.pragma_query_value(None, "quick_check", |row| row.get::<_, String>(0))?;
    if integrity != "ok" {
        return Err(RegistryError::InvalidState(format!(
            "registry database integrity check failed: {integrity}"
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn restrict_database_permissions(path: &Path) -> Result<(), RegistryError> {
    use std::os::unix::fs::PermissionsExt as _;

    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    for suffix in ["-wal", "-shm"] {
        let sidecar = sidecar_path(path, suffix);
        match std::fs::set_permissions(&sidecar, std::fs::Permissions::from_mode(0o600)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut value = OsString::from(path.as_os_str());
    value.push(suffix);
    PathBuf::from(value)
}

#[cfg(not(unix))]
fn restrict_database_permissions(_path: &Path) -> Result<(), RegistryError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{initialize, open_reader};

    #[test]
    fn initialized_connection_uses_wal_full_sync_and_foreign_keys() {
        let directory = tempfile::tempdir().expect("temporary registry");
        let path = directory.path().join("registry.sqlite3");

        let (connection, first_id) = initialize(&path).expect("initialize registry schema");
        let journal_mode: String = connection
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .expect("query journal_mode");
        let synchronous: i64 = connection
            .pragma_query_value(None, "synchronous", |row| row.get(0))
            .expect("query synchronous");
        let foreign_keys: i64 = connection
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .expect("query foreign_keys");
        assert!(
            journal_mode.eq_ignore_ascii_case("wal"),
            "expected WAL journal_mode, got `{journal_mode}`"
        );
        assert_eq!(synchronous, 2, "expected PRAGMA synchronous = FULL (2)");
        assert_eq!(foreign_keys, 1, "expected PRAGMA foreign_keys = ON (1)");

        let reader = open_reader(&path).expect("open read-only WAL reader");
        let query_only: i64 = reader
            .pragma_query_value(None, "query_only", |row| row.get(0))
            .expect("query query_only");
        assert_eq!(query_only, 1, "expected reader PRAGMA query_only = ON (1)");
        drop(reader);
        drop(connection);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;

            let wal = super::sidecar_path(&path, "-wal");
            let shm = super::sidecar_path(&path, "-shm");
            std::fs::write(&wal, b"").expect("create loose wal");
            std::fs::write(&shm, b"").expect("create loose shm");
            std::fs::set_permissions(&wal, std::fs::Permissions::from_mode(0o644))
                .expect("loosen wal mode");
            std::fs::set_permissions(&shm, std::fs::Permissions::from_mode(0o644))
                .expect("loosen shm mode");
        }

        let (reopened, second_id) = initialize(&path).expect("reopen registry schema");
        assert_eq!(second_id, first_id);
        let reopened_mode: String = reopened
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .expect("query reopened journal_mode");
        assert!(
            reopened_mode.eq_ignore_ascii_case("wal"),
            "expected reopened WAL journal_mode, got `{reopened_mode}`"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;

            for file in [
                path.clone(),
                super::sidecar_path(&path, "-wal"),
                super::sidecar_path(&path, "-shm"),
            ] {
                if let Ok(meta) = std::fs::metadata(&file) {
                    assert_eq!(
                        meta.permissions().mode() & 0o777,
                        0o600,
                        "expected 0600 on {}",
                        file.display()
                    );
                }
            }
        }
    }
}
