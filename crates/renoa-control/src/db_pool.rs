//! Pooled SQLite connections for coordinator storage and browser sessions.
//!
//! Each checkout owns one `Connection` exclusively outside the pool mutex, so
//! WAL readers run concurrently without sharing a connection across threads.
//! A connection with an open transaction or after an unwind is dropped rather
//! than returned to the pool.

use std::{
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use rusqlite::{Connection, OpenFlags};

use crate::{
    ControlError,
    store::{blocking, sqlite_error},
};

/// Maximum idle connections retained per pool.
const MAX_IDLE_CONNECTIONS: usize = 8;

/// Connection PRAGMAs applied to every pooled connection after opening.
/// `journal_mode = WAL` is persisted once during store initialization.
const CONNECTION_PRAGMAS: &str = "PRAGMA foreign_keys = ON;
     PRAGMA synchronous = FULL;
     PRAGMA busy_timeout = 5000;";

#[derive(Clone, Copy)]
enum OpenMode {
    /// Coordinator store: database already initialized in WAL mode.
    ReadWriteCreate,
    /// Browser sessions: database must already exist; never creates a file.
    ReadWriteExisting,
}

impl OpenMode {
    fn open(self, path: &Path) -> Result<Connection, ControlError> {
        let flags = match self {
            Self::ReadWriteCreate => {
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX
            }
            Self::ReadWriteExisting => {
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX
            }
        };
        let connection = Connection::open_with_flags(path, flags).map_err(sqlite_error)?;
        connection
            .execute_batch(CONNECTION_PRAGMAS)
            .map_err(sqlite_error)?;
        Ok(connection)
    }
}

struct PoolInner {
    path: PathBuf,
    mode: OpenMode,
    idle: Mutex<Vec<Connection>>,
}

#[derive(Clone)]
pub(crate) struct ControlDb {
    inner: Arc<PoolInner>,
}

impl fmt::Debug for ControlDb {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ControlDb")
            .field("path", &self.inner.path)
            .finish()
    }
}

impl ControlDb {
    /// Opens the coordinator database, enables WAL once, runs `init`, and
    /// retains the initialized connection as the pool's first idle slot.
    pub(crate) fn open_initialized(
        path: PathBuf,
        init: impl FnOnce(&mut Connection) -> Result<(), ControlError>,
    ) -> Result<Self, ControlError> {
        let mut connection = OpenMode::ReadWriteCreate.open(&path)?;
        connection
            .execute_batch("PRAGMA journal_mode = WAL;")
            .map_err(sqlite_error)?;
        init(&mut connection)?;
        let idle = if connection.is_autocommit() {
            vec![connection]
        } else {
            Vec::new()
        };
        Ok(Self {
            inner: Arc::new(PoolInner {
                path,
                mode: OpenMode::ReadWriteCreate,
                idle: Mutex::new(idle),
            }),
        })
    }

    /// Creates a lazy pool for an existing database (never creates the file).
    pub(crate) fn open_existing(path: PathBuf) -> Self {
        Self {
            inner: Arc::new(PoolInner {
                path,
                mode: OpenMode::ReadWriteExisting,
                idle: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Runs a blocking SQLite closure on a checked-out pooled connection.
    /// If `operation` panics, `return_connection` is skipped and the connection
    /// is dropped on unwind rather than recycled.
    pub(crate) async fn with_connection<T, F>(&self, operation: F) -> Result<T, ControlError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, ControlError> + Send + 'static,
    {
        let db = self.clone();
        blocking(move || {
            let mut connection = db.take_connection()?;
            let result = operation(&mut connection);
            db.return_connection(connection);
            result
        })
        .await
    }

    fn take_connection(&self) -> Result<Connection, ControlError> {
        match lock_idle(&self.inner).pop() {
            Some(connection) => Ok(connection),
            None => self.inner.mode.open(&self.inner.path),
        }
    }

    fn return_connection(&self, connection: Connection) {
        if !connection.is_autocommit() {
            return;
        }
        let mut idle = lock_idle(&self.inner);
        if idle.len() < MAX_IDLE_CONNECTIONS {
            idle.push(connection);
        }
    }

    #[cfg(test)]
    pub(crate) fn idle_count(&self) -> usize {
        lock_idle(&self.inner).len()
    }
}

fn lock_idle(pool: &PoolInner) -> MutexGuard<'_, Vec<Connection>> {
    pool.idle.lock().unwrap_or_else(|poison| {
        pool.idle.clear_poison();
        let mut guard = poison.into_inner();
        guard.clear();
        guard
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pool_reuses_connections_and_evicts_uncommitted_or_panicked_handles() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("pool.sqlite");
        let db = ControlDb::open_initialized(path, |conn| {
            conn.execute_batch("CREATE TABLE items (id INTEGER PRIMARY KEY);")
                .map_err(sqlite_error)
        })
        .expect("open pool");
        assert_eq!(db.idle_count(), 1, "initialized connection seeds the pool");

        // Tag the pooled connection via a connection-local temp table; a
        // reused connection sees it while a freshly opened one would not.
        db.with_connection(|conn| {
            conn.execute_batch("CREATE TEMP TABLE pool_marker (v INTEGER);")
                .map_err(sqlite_error)
        })
        .await
        .expect("create temp marker");
        assert_eq!(db.idle_count(), 1);

        let reused: bool = db
            .with_connection(|conn| {
                conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_temp_master WHERE name = 'pool_marker')",
                    [],
                    |row| row.get(0),
                )
                .map_err(sqlite_error)
            })
            .await
            .expect("check marker");
        assert!(reused, "subsequent query must reuse the pooled connection");
        assert_eq!(db.idle_count(), 1);

        // A connection left with an open transaction must be evicted on drop.
        db.with_connection(|conn| {
            conn.execute_batch("BEGIN").map_err(sqlite_error)?;
            assert!(!conn.is_autocommit());
            Ok(())
        })
        .await
        .expect("leave tx open");
        assert_eq!(
            db.idle_count(),
            0,
            "connection with uncommitted transaction must be dropped, not recycled"
        );

        // Re-seed one idle connection, then unwind inside a closure: pool must
        // evict the panicked handle and stay usable afterward.
        db.with_connection(|_| Ok(())).await.expect("re-seed");
        assert_eq!(db.idle_count(), 1);
        let panicked = db
            .with_connection(|_| -> Result<(), ControlError> { panic!("boom") })
            .await;
        assert!(panicked.is_err());
        assert_eq!(
            db.idle_count(),
            0,
            "panicked checkout must not return its connection to the pool"
        );
        let healthy: i64 = db
            .with_connection(|conn| {
                conn.query_row("SELECT 42", [], |row| row.get(0))
                    .map_err(sqlite_error)
            })
            .await
            .expect("pool remains usable after panic");
        assert_eq!(healthy, 42);
        assert_eq!(db.idle_count(), 1);
    }
}
