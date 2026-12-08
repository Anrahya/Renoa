//! Durable living boards owned by the Host and shared between agents and the owner.
//!
//! Each board lives in `host_library_items` (schema 58) keyed by a stable slug,
//! with composable generic blocks (`checklist`, `entries`, `metrics`, `table`,
//! `chart`, `markdown`), incarnation-scoped revision tokens (`<board_id>:<seq>`),
//! and `operation_id` receipts (`host_library_operations`) for idempotent retries.

mod chart;
mod list;
mod patch;
mod receipts;
pub mod schema;
mod store;
#[cfg(test)]
mod tests;
mod validate;

use std::path::{Path, PathBuf};

use renoa_home::RenoaHome;
use renoa_kernel::AgentId;
use rusqlite::Transaction;
use uuid::Uuid;

use crate::host::catalog::HostCatalogError;
pub use schema::{
    AddChecklistItem, Block, BlockItemRef, BoardKind, CandlePoint, ChartSeries, ChartType,
    ChecklistItem, FieldPair, LabeledValue, LedgerEntry, LibraryDelete, LibraryError, LibraryItem,
    LibraryPage, LibraryPatch, LibrarySummary, LibraryUpsert, MAX_BLOCKS_BYTES, MetricCard,
    ToggleChecklistItem, Tone, UpdatedBy, UpsertLedgerEntry,
};

/// Schema 58: durable living boards and mutation receipts owned by this Host.
pub(crate) fn initialize(tx: &Transaction<'_>) -> Result<(), HostCatalogError> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS host_library_items (
            slug TEXT PRIMARY KEY CHECK (length(slug) BETWEEN 1 AND 63),
            board_id TEXT NOT NULL CHECK (length(board_id) = 36),
            principal_id TEXT CHECK (principal_id IS NULL OR length(principal_id) = 36),
            agent_id TEXT REFERENCES host_agents(agent_id) ON DELETE SET NULL,
            title TEXT NOT NULL CHECK (length(title) BETWEEN 1 AND 120),
            subtitle TEXT NOT NULL DEFAULT '' CHECK (length(subtitle) <= 200),
            kind TEXT NOT NULL CHECK (kind IN ('living', 'brief')),
            pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
            archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
            revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
            blocks_json TEXT NOT NULL CHECK (
                json_valid(blocks_json) AND json_type(blocks_json) = 'array'
            ),
            updated_by TEXT NOT NULL CHECK (updated_by IN ('owner', 'agent')),
            created_at_ms INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL,
            CHECK (NOT (archived = 1 AND pinned = 1))
        ) STRICT;
        CREATE INDEX IF NOT EXISTS host_library_items_by_order
            ON host_library_items(archived, pinned DESC, updated_at_ms DESC, slug ASC);
        CREATE TABLE IF NOT EXISTS host_library_operations (
            operation_id TEXT PRIMARY KEY CHECK (length(operation_id) = 36),
            principal_id TEXT CHECK (principal_id IS NULL OR length(principal_id) = 36),
            request_sha256 TEXT NOT NULL CHECK (length(request_sha256) = 64),
            result_json TEXT NOT NULL CHECK (json_valid(result_json)),
            created_at_ms INTEGER NOT NULL
        ) STRICT;",
    )?;
    Ok(())
}

/// Turns a current catalog back into schema 57's tables.
#[cfg(test)]
pub(crate) fn restore_schema_57(connection: &rusqlite::Connection) {
    crate::host::catalog::restore_schema_58(connection);
    connection
        .execute_batch(
            "DROP TABLE IF EXISTS host_library_operations;
             DROP TABLE IF EXISTS host_library_items;",
        )
        .expect("restore schema 57");
}

#[derive(Clone, Debug)]
pub struct Library {
    database: PathBuf,
}

impl Library {
    #[must_use]
    pub fn open(home: &RenoaHome) -> Self {
        Self {
            database: home.host_database(),
        }
    }

    pub(crate) fn from_database(database: &Path) -> Self {
        Self {
            database: database.to_path_buf(),
        }
    }

    /// Lists one page of boards reachable by `principal`, ordered active-first,
    /// pinned-first, newest-first, then slug ascending.
    ///
    /// # Errors
    /// Returns [`LibraryError::Invalid`] for a malformed cursor, or storage errors.
    pub async fn list(
        &self,
        principal: Option<Uuid>,
        include_archived: bool,
        cursor: Option<&str>,
    ) -> Result<LibraryPage, LibraryError> {
        let db = self.database.clone();
        let cursor = cursor.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            list::list_sync(&db, principal, include_archived, cursor.as_deref(), None)
        })
        .await?
    }

    /// Reads one board by `slug`.
    ///
    /// # Errors
    /// Returns [`LibraryError::Invalid`], [`LibraryError::NotFound`],
    /// [`LibraryError::PermissionDenied`], or storage errors.
    pub async fn get(
        &self,
        principal: Option<Uuid>,
        slug: &str,
    ) -> Result<LibraryItem, LibraryError> {
        let db = self.database.clone();
        let slug = slug.to_owned();
        tokio::task::spawn_blocking(move || store::get_sync(&db, principal, &slug)).await?
    }

    /// Creates or replaces a board by `slug`.
    ///
    /// # Errors
    /// Returns [`LibraryError::Invalid`], [`LibraryError::PermissionDenied`],
    /// [`LibraryError::RevisionConflict`], [`LibraryError::OperationReused`], or storage errors.
    pub async fn upsert(
        &self,
        agent: Option<AgentId>,
        principal: Option<Uuid>,
        slug: &str,
        upsert: LibraryUpsert,
    ) -> Result<LibraryItem, LibraryError> {
        let db = self.database.clone();
        let slug = slug.to_owned();
        tokio::task::spawn_blocking(move || {
            store::upsert_sync(&db, agent, principal, &slug, upsert)
        })
        .await?
    }

    /// Applies an incremental patch to an existing board by `slug`.
    ///
    /// # Errors
    /// Returns [`LibraryError::Invalid`], [`LibraryError::NotFound`],
    /// [`LibraryError::PermissionDenied`], [`LibraryError::RevisionConflict`],
    /// [`LibraryError::OperationReused`], or storage errors.
    pub async fn patch(
        &self,
        agent: Option<AgentId>,
        principal: Option<Uuid>,
        slug: &str,
        patch: LibraryPatch,
    ) -> Result<LibraryItem, LibraryError> {
        let db = self.database.clone();
        let slug = slug.to_owned();
        tokio::task::spawn_blocking(move || store::patch_sync(&db, agent, principal, &slug, patch))
            .await?
    }

    /// Deletes a board reachable by `principal`, returning whether a row was removed.
    ///
    /// # Errors
    /// Returns [`LibraryError::Invalid`], [`LibraryError::RevisionConflict`],
    /// [`LibraryError::OperationReused`], or storage errors.
    pub async fn delete(
        &self,
        principal: Option<Uuid>,
        slug: &str,
        operation_id: Option<Uuid>,
        expected_revision: Option<&str>,
    ) -> Result<bool, LibraryError> {
        let db = self.database.clone();
        let slug = slug.to_owned();
        let expected = expected_revision.map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            store::delete_sync(&db, principal, &slug, operation_id, expected.as_deref())
        })
        .await?
    }
}
