//! Owned, linearizable read-only SQLite connection cache for `host.sqlite3`.
//!
//! Keeps one read-only `Connection` pinned to the file's `(dev, ino)` so high-
//! frequency pollers (`host_id`, `owed_wakes`, idle automation/check ticks, app
//! routing lookups) avoid re-opening the file and re-parsing the catalog schema
//! on every call while still detecting file deletion, file replacement, schema
//! changes, and in-place commits immediately via `(dev, ino)` and
//! `PRAGMA data_version`.

use std::{fmt, path::Path};

use rusqlite::Connection;
use uuid::Uuid;

use super::HostCatalogError;

/// Process-local pinned read-only connection owned by one long-lived Host
/// handle (`HostConfig`, `AutomationScheduler`, `HostFeed`, or `Apps`).
/// Dropping the owner closes the connection deterministically.
#[derive(Default)]
pub(crate) struct CachedReader {
    /// Serializes access to the single pinned connection; only locked inside
    /// `spawn_blocking` critical sections, never across `.await`.
    #[cfg(unix)]
    state: std::sync::Mutex<Option<PinnedReader>>,
}

impl fmt::Debug for CachedReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedReader").finish_non_exhaustive()
    }
}

#[cfg(unix)]
struct PinnedReader {
    dev: u64,
    ino: u64,
    connection: Connection,
    data_version: i64,
    host_id: Option<Uuid>,
}

impl CachedReader {
    /// Executes a read-only closure against a schema-verified connection for
    /// `path`, reusing the pinned connection when `(dev, ino)` is unchanged.
    ///
    /// Panic-safe: the connection is moved out of the cache slot before `op`
    /// runs and only returned if `op` returns `Ok` with `is_autocommit()`;
    /// errors, panics, or leaked transactions drop the connection cleanly.
    pub(crate) fn query<T, E>(
        &self,
        path: &Path,
        op: impl FnOnce(&Connection) -> Result<T, E>,
    ) -> Result<T, E>
    where
        E: From<HostCatalogError>,
    {
        #[cfg(unix)]
        {
            let mut guard = self.lock_state();
            let pinned = take_pinned(&mut guard, path).map_err(E::from)?;
            let result = op(&pinned.connection);
            if result.is_ok() && pinned.connection.is_autocommit() {
                *guard = Some(pinned);
            }
            result
        }

        #[cfg(not(unix))]
        {
            let connection = super::open_read_only(path).map_err(E::from)?;
            op(&connection)
        }
    }

    /// Returns the durable `host_identity.host_id` stored in `path`, reusing
    /// the cached UUID when neither `(dev, ino)` nor `PRAGMA data_version` has
    /// changed since the last read.
    pub(crate) fn host_id(&self, path: &Path) -> Result<Uuid, HostCatalogError> {
        #[cfg(unix)]
        {
            let mut guard = self.lock_state();
            let mut pinned = take_pinned(&mut guard, path)?;
            if let Some(id) = pinned.host_id {
                *guard = Some(pinned);
                return Ok(id);
            }
            let id = read_host_id(&pinned.connection)?;
            pinned.host_id = Some(id);
            *guard = Some(pinned);
            Ok(id)
        }

        #[cfg(not(unix))]
        {
            let connection = super::open_read_only(path)?;
            read_host_id(&connection)
        }
    }

    #[cfg(unix)]
    fn lock_state(&self) -> std::sync::MutexGuard<'_, Option<PinnedReader>> {
        match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                // Discard any connection left behind by an unwinding caller.
                let mut guard = poisoned.into_inner();
                *guard = None;
                guard
            }
        }
    }
}

#[cfg(unix)]
fn take_pinned(
    slot: &mut Option<PinnedReader>,
    path: &Path,
) -> Result<PinnedReader, HostCatalogError> {
    let existing = slot.take();
    let (dev, ino) = file_identity(path)?;
    match existing {
        Some(mut pinned) if pinned.dev == dev && pinned.ino == ino => {
            refresh_if_changed(&mut pinned)?;
            Ok(pinned)
        }
        _ => open_pinned(path, dev, ino),
    }
}

#[cfg(unix)]
fn file_identity(path: &Path) -> Result<(u64, u64), HostCatalogError> {
    use std::os::unix::fs::MetadataExt as _;

    let metadata = std::fs::metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(unix)]
fn refresh_if_changed(pinned: &mut PinnedReader) -> Result<(), HostCatalogError> {
    // Read `PRAGMA data_version` strictly BEFORE re-verifying schema or
    // invalidating `host_id`: any concurrent commit after this point advances
    // `data_version` again, so a stale value can never be stamped with a newer
    // `data_version`.
    let data_version = read_data_version(&pinned.connection)?;
    if data_version == pinned.data_version {
        return Ok(());
    }
    super::verify_schema_version(&pinned.connection)?;
    pinned.data_version = data_version;
    pinned.host_id = None;
    Ok(())
}

#[cfg(unix)]
fn open_pinned(path: &Path, mut dev: u64, mut ino: u64) -> Result<PinnedReader, HostCatalogError> {
    // Re-check `(dev, ino)` after open once so a file replacement between
    // `stat` and `open` cannot pin a deleted file under an old inode number.
    for _ in 0..2 {
        let connection = super::open_read_only_unverified(path)?;
        // Capture `data_version` strictly BEFORE `verify_schema_version` so any
        // concurrent schema or row change during open advances `data_version`
        // relative to this baseline rather than being stamped as verified.
        let data_version = read_data_version(&connection)?;
        super::verify_schema_version(&connection)?;
        let (after_dev, after_ino) = file_identity(path)?;
        if (after_dev, after_ino) == (dev, ino) {
            return Ok(PinnedReader {
                dev,
                ino,
                connection,
                data_version,
                host_id: None,
            });
        }
        dev = after_dev;
        ino = after_ino;
    }
    Err(HostCatalogError::Invalid(
        "Host catalog file changed concurrently while opening".to_owned(),
    ))
}

#[cfg(unix)]
fn read_data_version(connection: &Connection) -> Result<i64, HostCatalogError> {
    Ok(connection.pragma_query_value(None, "data_version", |row| row.get(0))?)
}

fn read_host_id(connection: &Connection) -> Result<Uuid, HostCatalogError> {
    let value: String = connection
        .prepare_cached("SELECT host_id FROM host_identity WHERE singleton = 1")?
        .query_row([], |row| row.get(0))?;
    Uuid::parse_str(&value).map_err(|error| {
        HostCatalogError::Invalid(format!("stored host identity is invalid: {error}"))
    })
}
