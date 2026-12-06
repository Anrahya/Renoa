//! Durable living boards owned by the Host and shared between agents and the owner.
//!
//! Each board lives in `host_library_items` (schema 58) keyed by a stable slug,
//! with composable generic blocks (`checklist`, `entries`, `metrics`, `table`,
//! `chart`, `markdown`). Agents write through the single resident `library` tool
//! under `renoa.owner`; surfaces read and edit directly over `/v1/host/library`
//! without waking a model.

mod chart;
mod patch;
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
    ChecklistItem, FieldPair, LabeledValue, LedgerEntry, LibraryError, LibraryItem, LibraryPatch,
    LibrarySummary, LibraryUpsert, MAX_BLOCKS_BYTES, MetricCard, ToggleChecklistItem, Tone,
    UpsertLedgerEntry,
};

/// Schema 58: durable living boards owned by this Host.
pub(crate) fn initialize(tx: &Transaction<'_>) -> Result<(), HostCatalogError> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS host_library_items (
            slug TEXT PRIMARY KEY CHECK (length(slug) BETWEEN 1 AND 63),
            principal_id TEXT CHECK (principal_id IS NULL OR length(principal_id) = 36),
            agent_id TEXT REFERENCES host_agents(agent_id) ON DELETE SET NULL,
            title TEXT NOT NULL CHECK (length(title) BETWEEN 1 AND 120),
            subtitle TEXT NOT NULL DEFAULT '' CHECK (length(subtitle) <= 200),
            kind TEXT NOT NULL CHECK (kind IN ('reused', 'brief')),
            pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
            archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
            revision INTEGER NOT NULL DEFAULT 1 CHECK (revision >= 1),
            blocks_json TEXT NOT NULL CHECK (
                json_valid(blocks_json) AND json_type(blocks_json) = 'array'
            ),
            created_at_ms INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL,
            CHECK (NOT (archived = 1 AND pinned = 1))
        ) STRICT;
        CREATE INDEX IF NOT EXISTS host_library_items_by_order
            ON host_library_items(archived, pinned DESC, updated_at_ms DESC);",
    )?;
    Ok(())
}

/// Turns a schema 58 catalog back into schema 57's tables.
#[cfg(test)]
pub(crate) fn restore_schema_57(connection: &rusqlite::Connection) {
    connection
        .execute_batch("DROP TABLE IF EXISTS host_library_items;")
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

    /// Lists boards reachable by `principal`, ordered pinned-first then newest.
    ///
    /// # Errors
    /// Returns [`LibraryError::Catalog`] or [`LibraryError::Background`] if storage fails.
    pub async fn list(
        &self,
        principal: Option<Uuid>,
        include_archived: bool,
    ) -> Result<Vec<LibrarySummary>, LibraryError> {
        let db = self.database.clone();
        tokio::task::spawn_blocking(move || store::list_sync(&db, principal, include_archived))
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
    /// [`LibraryError::RevisionConflict`], or storage errors.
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
    /// [`LibraryError::PermissionDenied`], [`LibraryError::RevisionConflict`], or storage errors.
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
    /// Returns [`LibraryError::Invalid`] or storage errors.
    pub async fn delete(&self, principal: Option<Uuid>, slug: &str) -> Result<bool, LibraryError> {
        let db = self.database.clone();
        let slug = slug.to_owned();
        tokio::task::spawn_blocking(move || store::delete_sync(&db, principal, &slug)).await?
    }
}
