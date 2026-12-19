use std::{
    collections::BTreeSet,
    fs::File,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use renoa_registry_protocol::{
    MAX_PACKAGE_ARCHIVE_BYTES, PackageRecord, PublishDisposition, PublishResult, RegistryChanges,
    RegistryId, RegistryStatus, Sha256Digest,
};
use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};
use thiserror::Error;

use crate::{blob, schema};

const DATABASE_FILE: &str = "registry.sqlite3";
const BLOBS_DIRECTORY: &str = "blobs";
const STAGING_DIRECTORY: &str = "staging";
const LOCK_FILE: &str = "registry.lock";

#[derive(Clone)]
pub(crate) struct RegistryStore {
    _lock: Arc<File>,
    writer: Arc<Mutex<Connection>>,
    reader: Arc<Mutex<Connection>>,
    blobs: Arc<PathBuf>,
    staging: Arc<PathBuf>,
    registry_id: RegistryId,
}

/// Proof that an uploaded staging archive has been written, flushed, `fsync`ed,
/// and verified against its declared SHA-256 digest and byte length.
///
/// Owns the staging file until [`RegistryStore::publish`] renames or deletes
/// it, removing any unconsumed staging file automatically on drop so errors and
/// task cancellations leave no residue.
pub(crate) struct VerifiedStagingFile {
    path: Option<PathBuf>,
    archive_digest: Sha256Digest,
    archive_bytes: u64,
}

impl VerifiedStagingFile {
    pub(crate) fn from_verified_upload(
        path: PathBuf,
        archive_digest: Sha256Digest,
        archive_bytes: u64,
    ) -> Result<Self, RegistryError> {
        if archive_bytes == 0 || archive_bytes > MAX_PACKAGE_ARCHIVE_BYTES {
            return Err(RegistryError::InvalidRequest(format!(
                "archive size must be between 1 and {MAX_PACKAGE_ARCHIVE_BYTES} bytes"
            )));
        }
        Ok(Self {
            path: Some(path),
            archive_digest,
            archive_bytes,
        })
    }

    fn path(&self) -> Result<&Path, RegistryError> {
        self.path.as_deref().ok_or_else(|| {
            RegistryError::InvalidState("staging file was already consumed".to_owned())
        })
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for VerifiedStagingFile {
    fn drop(&mut self) {
        if let Some(path) = self.path.take()
            && let Err(error) = blob::remove_staging(&path)
        {
            eprintln!("renoa-registry: staging cleanup failed: {error}");
        }
    }
}

#[derive(Debug, Error)]
pub enum RegistryError {
    #[error("registry I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("registry database failed: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("invalid registry state: {0}")]
    InvalidState(String),
    #[error("invalid registry request: {0}")]
    InvalidRequest(String),
    #[error("registry package was not found")]
    NotFound,
    #[error("registry package conflicts with its existing content: {0}")]
    Conflict(String),
    #[error("registry worker failed: {0}")]
    Worker(#[from] tokio::task::JoinError),
}

impl RegistryStore {
    pub(crate) fn open(root: &Path) -> Result<Self, RegistryError> {
        let root = blob::initialize_directory(root)?;
        let lock = blob::acquire_lock(&root.join(LOCK_FILE))?;
        let blobs = blob::initialize_directory(&root.join(BLOBS_DIRECTORY))?;
        let staging = blob::initialize_directory(&root.join(STAGING_DIRECTORY))?;
        let database = root.join(DATABASE_FILE);
        let (writer, registry_id) = schema::initialize(&database)?;
        let reader = schema::open_reader(&database)?;
        let store = Self {
            _lock: Arc::new(lock),
            writer: Arc::new(Mutex::new(writer)),
            reader: Arc::new(Mutex::new(reader)),
            blobs: Arc::new(blobs),
            staging: Arc::new(staging),
            registry_id,
        };
        blob::clean_staging(&store.staging)?;
        let referenced = store.verify_records()?;
        blob::clean_unreferenced(&store.blobs, &referenced)?;
        Ok(store)
    }

    pub(crate) fn status(&self) -> Result<RegistryStatus, RegistryError> {
        let connection = self.lock_reader()?;
        let mut statement =
            connection.prepare_cached("SELECT COALESCE(MAX(revision), 0) FROM packages")?;
        let current = statement.query_row([], |row| row.get::<_, i64>(0).and_then(sql_u64))?;
        Ok(RegistryStatus::new(self.registry_id, current))
    }

    pub(crate) fn changes(
        &self,
        after: u64,
        limit: usize,
    ) -> Result<RegistryChanges, RegistryError> {
        if !(1..=256).contains(&limit) {
            return Err(RegistryError::InvalidRequest(
                "change limit must be between 1 and 256".to_owned(),
            ));
        }
        let after = i64::try_from(after).map_err(|_| {
            RegistryError::InvalidRequest("change cursor exceeds SQLite range".to_owned())
        })?;
        let limit = i64::try_from(limit).map_err(|_| {
            RegistryError::InvalidRequest("change limit exceeds SQLite range".to_owned())
        })?;
        let mut connection = self.lock_reader()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Deferred)?;
        let current = {
            let mut max_statement =
                transaction.prepare_cached("SELECT COALESCE(MAX(revision), 0) FROM packages")?;
            max_statement.query_row([], |row| row.get::<_, i64>(0).and_then(sql_u64))?
        };
        let packages = {
            let mut statement = transaction.prepare_cached(
                "SELECT revision, package_digest, archive_digest, archive_bytes
                 FROM packages WHERE revision > ?1 ORDER BY revision LIMIT ?2",
            )?;
            statement
                .query_map(params![after, limit], record_from_row)?
                .collect::<Result<Vec<_>, _>>()?
        };
        transaction.commit()?;
        Ok(RegistryChanges::new(self.registry_id, current, packages))
    }

    pub(crate) fn package(&self, digest: &Sha256Digest) -> Result<PackageRecord, RegistryError> {
        let connection = self.lock_reader()?;
        let mut statement = connection.prepare_cached(
            "SELECT revision, package_digest, archive_digest, archive_bytes
             FROM packages WHERE package_digest = ?1",
        )?;
        statement
            .query_row([digest.as_str()], record_from_row)
            .optional()?
            .ok_or(RegistryError::NotFound)
    }

    pub(crate) fn verify_package_exists(&self, digest: &Sha256Digest) -> Result<(), RegistryError> {
        let record = self.package(digest)?;
        let path = self.blobs.join(record.archive_digest().as_str());
        blob::verify_metadata(&path, record.archive_bytes())
    }

    pub(crate) fn open_package_blob(
        &self,
        digest: &Sha256Digest,
    ) -> Result<(PackageRecord, File), RegistryError> {
        let record = self.package(digest)?;
        let path = self.blobs.join(record.archive_digest().as_str());
        let file = blob::open_verified_metadata(&path, record.archive_bytes())?;
        Ok((record, file))
    }

    pub(crate) fn staging_path(&self) -> PathBuf {
        self.staging
            .join(format!("upload-{}.tar", uuid::Uuid::new_v4()))
    }

    pub(crate) fn publish(
        &self,
        package_digest: &Sha256Digest,
        mut staged: VerifiedStagingFile,
    ) -> Result<PublishResult, RegistryError> {
        let staging_path = staged.path()?.to_path_buf();
        if !is_direct_child(&self.staging, &staging_path) {
            // Never mutate or delete a foreign path outside the staging directory.
            staged.disarm();
            return Err(RegistryError::InvalidState(
                "staging file is outside the registry staging directory".to_owned(),
            ));
        }
        let mut connection = self.lock_writer()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = {
            let mut select = transaction.prepare_cached(
                "SELECT archive_digest, archive_bytes, revision
                 FROM packages WHERE package_digest = ?1",
            )?;
            select
                .query_row([package_digest.as_str()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        sql_u64(row.get::<_, i64>(1)?)?,
                        sql_u64(row.get::<_, i64>(2)?)?,
                    ))
                })
                .optional()?
        };
        if let Some((stored_archive, stored_bytes, revision)) = existing {
            if stored_archive != staged.archive_digest.as_str()
                || stored_bytes != staged.archive_bytes
            {
                return Err(RegistryError::Conflict(package_digest.to_string()));
            }
            let blob_path = self.blobs.join(staged.archive_digest.as_str());
            blob::verify_metadata(&blob_path, stored_bytes)?;
            blob::remove_staging(&staging_path)?;
            staged.disarm();
            transaction.commit()?;
            return PublishResult::new(self.registry_id, revision, PublishDisposition::Existing)
                .map_err(|error| RegistryError::InvalidState(error.to_string()));
        }
        blob::publish_verified(
            &staging_path,
            &self.blobs,
            &staged.archive_digest,
            staged.archive_bytes,
        )?;
        staged.disarm();
        let revision = {
            let mut next_revision = transaction
                .prepare_cached("SELECT COALESCE(MAX(revision), 0) + 1 FROM packages")?;
            next_revision.query_row([], |row| row.get::<_, i64>(0).and_then(sql_u64))?
        };
        let stored_archive_bytes = sql_i64(staged.archive_bytes)?;
        let stored_revision = sql_i64(revision)?;
        {
            let mut insert = transaction.prepare_cached(
                "INSERT INTO packages(package_digest, archive_digest, archive_bytes, revision)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            insert.execute(params![
                package_digest.as_str(),
                staged.archive_digest.as_str(),
                stored_archive_bytes,
                stored_revision
            ])?;
        }
        transaction.commit()?;
        PublishResult::new(self.registry_id, revision, PublishDisposition::Published)
            .map_err(|error| RegistryError::InvalidState(error.to_string()))
    }

    pub(crate) fn discard_staging(path: &Path) -> Result<(), RegistryError> {
        blob::remove_staging(path)
    }

    fn lock_writer(&self) -> Result<MutexGuard<'_, Connection>, RegistryError> {
        self.writer.lock().map_err(|_| {
            RegistryError::InvalidState("registry writer database lock was poisoned".to_owned())
        })
    }

    fn lock_reader(&self) -> Result<MutexGuard<'_, Connection>, RegistryError> {
        self.reader.lock().map_err(|_| {
            RegistryError::InvalidState("registry reader database lock was poisoned".to_owned())
        })
    }

    fn verify_records(&self) -> Result<BTreeSet<String>, RegistryError> {
        let status = self.status()?;
        let mut after = 0;
        let mut referenced = BTreeSet::new();
        while after < status.current_revision() {
            let changes = self.changes(after, 256)?;
            if changes.packages().is_empty() {
                return Err(RegistryError::InvalidState(
                    "registry revision log contains a gap".to_owned(),
                ));
            }
            for record in changes.packages() {
                if record.revision() != after + 1 {
                    return Err(RegistryError::InvalidState(
                        "registry revision log is not contiguous".to_owned(),
                    ));
                }
                let path = self.blobs.join(record.archive_digest().as_str());
                blob::verify_file(&path, record.archive_digest(), record.archive_bytes())?;
                referenced.insert(record.archive_digest().to_string());
                after = record.revision();
            }
        }
        Ok(referenced)
    }
}

fn is_direct_child(directory: &Path, candidate: &Path) -> bool {
    candidate.parent() == Some(directory)
        && matches!(
            candidate.components().next_back(),
            Some(Component::Normal(_))
        )
}

fn record_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PackageRecord> {
    let revision = sql_u64(row.get::<_, i64>(0)?)?;
    let package = row.get::<_, String>(1)?;
    let archive = row.get::<_, String>(2)?;
    let bytes = sql_u64(row.get::<_, i64>(3)?)?;
    let package = Sha256Digest::parse(package).map_err(to_sql_error)?;
    let archive = Sha256Digest::parse(archive).map_err(to_sql_error)?;
    PackageRecord::new(revision, package, archive, bytes).map_err(to_sql_error)
}

fn sql_u64(value: i64) -> rusqlite::Result<u64> {
    u64::try_from(value).map_err(to_sql_error)
}

fn sql_i64(value: u64) -> Result<i64, RegistryError> {
    i64::try_from(value).map_err(|_| {
        RegistryError::InvalidState("registry integer exceeds SQLite range".to_owned())
    })
}

fn to_sql_error(error: impl std::error::Error + Send + Sync + 'static) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
}

#[cfg(test)]
mod tests {
    use renoa_registry_protocol::Sha256Digest;

    use super::{RegistryError, RegistryStore, VerifiedStagingFile, is_direct_child};

    #[test]
    fn readers_do_not_block_while_writer_lock_is_held() {
        let directory = tempfile::tempdir().expect("temporary registry");
        let store = RegistryStore::open(directory.path()).expect("open registry store");
        let package = Sha256Digest::parse("a".repeat(64)).expect("package digest");
        let archive = Sha256Digest::parse("b".repeat(64)).expect("archive digest");
        let staging_path = store.staging_path();
        std::fs::write(&staging_path, b"payload").expect("write staging file");
        let staged = VerifiedStagingFile::from_verified_upload(staging_path, archive, 7)
            .expect("verified staging");
        store.publish(&package, staged).expect("publish package");

        let _writer_guard = store.writer.lock().expect("hold writer lock");
        assert_eq!(
            store
                .status()
                .expect("status while writer locked")
                .current_revision(),
            1
        );
        assert_eq!(
            store
                .changes(0, 10)
                .expect("changes while writer locked")
                .packages()
                .len(),
            1
        );
        assert_eq!(
            store
                .package(&package)
                .expect("package while writer locked")
                .revision(),
            1
        );
    }

    #[test]
    fn publish_conflict_cleans_up_staging_and_rejects_parent_traversal() {
        let directory = tempfile::tempdir().expect("temporary registry");
        let store = RegistryStore::open(directory.path()).expect("open registry store");
        assert!(!is_direct_child(&store.staging, &store.staging.join("..")));
        assert!(!is_direct_child(&store.staging, &store.staging.join(".")));
        assert!(is_direct_child(
            &store.staging,
            &store.staging.join("upload-1.tar")
        ));

        let foreign_file = directory.path().join("do-not-delete.txt");
        std::fs::write(&foreign_file, b"keep").expect("write foreign file");
        let foreign_staged = VerifiedStagingFile::from_verified_upload(
            foreign_file.clone(),
            Sha256Digest::parse("f".repeat(64)).expect("foreign archive"),
            4,
        )
        .expect("foreign staged");
        assert!(matches!(
            store.publish(
                &Sha256Digest::parse("0".repeat(64)).expect("foreign package"),
                foreign_staged,
            ),
            Err(RegistryError::InvalidState(_))
        ));
        assert!(
            foreign_file.exists(),
            "rejecting an out-of-staging path must not delete the foreign file"
        );

        let package = Sha256Digest::parse("c".repeat(64)).expect("package digest");
        let first_archive = Sha256Digest::parse("d".repeat(64)).expect("first archive");
        let first_path = store.staging_path();
        std::fs::write(&first_path, b"first").expect("write first staging");
        let first = VerifiedStagingFile::from_verified_upload(first_path, first_archive, 5)
            .expect("first verified staging");
        store.publish(&package, first).expect("publish first");

        let second_archive = Sha256Digest::parse("e".repeat(64)).expect("second archive");
        let second_path = store.staging_path();
        std::fs::write(&second_path, b"second").expect("write second staging");
        let second =
            VerifiedStagingFile::from_verified_upload(second_path.clone(), second_archive, 6)
                .expect("second verified staging");
        assert!(matches!(
            store.publish(&package, second),
            Err(RegistryError::Conflict(_))
        ));
        assert!(
            !second_path.exists(),
            "VerifiedStagingFile drop must remove staging file on Conflict"
        );
    }
}
