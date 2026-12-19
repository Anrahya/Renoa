use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Mutex,
};

use renoa_core::StoreError;
use rusqlite::{Connection, OpenFlags};

use crate::sqlite_error;

/// Single reusable SQLite connection for [`crate::SqliteRunStore`]; only locked
/// inside `spawn_blocking` critical sections, never across `.await`.
pub(crate) struct RunStoreConnection {
    path: PathBuf,
    connection: Mutex<Option<Connection>>,
}

impl fmt::Debug for RunStoreConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunStoreConnection")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl RunStoreConnection {
    pub(crate) fn new(path: PathBuf, connection: Connection) -> Self {
        Self {
            path,
            connection: Mutex::new(Some(connection)),
        }
    }

    pub(crate) fn with_connection<T>(
        &self,
        op: impl FnOnce(&mut Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let mut guard = match self.connection.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                let mut guard = poisoned.into_inner();
                *guard = None;
                self.connection.clear_poison();
                guard
            }
        };
        let mut connection = match guard.take() {
            Some(connection) => connection,
            None => open_connection(&self.path)?,
        };
        let result = op(&mut connection);
        if result.is_ok() && connection.is_autocommit() {
            *guard = Some(connection);
        }
        result
    }
}

pub(crate) fn open_connection(path: &Path) -> Result<Connection, StoreError> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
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

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::{RunStoreConnection, open_connection};

    #[test]
    fn pool_recovers_and_keeps_reusing_after_a_panic() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("pool.db");
        let conn = open_connection(&path).expect("open");
        let pool = RunStoreConnection::new(path, conn);

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = pool.with_connection::<()>(|_| panic!("injected poison"));
        }));
        assert!(panicked.is_err());

        // First call after panic opens a healthy replacement connection.
        pool.with_connection(|c| {
            c.execute_batch(
                "CREATE TEMP TABLE poison_probe (v INTEGER); INSERT INTO poison_probe VALUES (7);",
            )
            .map_err(crate::sqlite_error)
        })
        .expect("call after panic");

        // Second call must reuse that replacement connection instead of re-evicting on stale poison.
        let value: i64 = pool
            .with_connection(|c| {
                c.query_row("SELECT v FROM poison_probe", [], |row| row.get(0))
                    .map_err(crate::sqlite_error)
            })
            .expect("must reuse connection after poison was cleared");
        assert_eq!(value, 7);
    }
}
