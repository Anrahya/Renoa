//! SQLite CRUD transactions for `host_library_items`.

use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use renoa_kernel::AgentId;
use rusqlite::{OptionalExtension as _, TransactionBehavior, params};
use uuid::Uuid;

use crate::host::catalog::{self, HostCatalogError};

use super::{
    patch,
    schema::{
        Block, BoardKind, LibraryError, LibraryItem, LibraryPatch, LibrarySummary, LibraryUpsert,
        MAX_LIST_ITEMS,
    },
    validate::{self, validate_slug, validate_subtitle, validate_title},
};

const LIST_ALL_SQL: &str =
    "SELECT slug, title, subtitle, kind, pinned, archived, revision, agent_id,
        json_array_length(blocks_json), created_at_ms, updated_at_ms
 FROM host_library_items
 WHERE (principal_id IS NULL OR principal_id = ?1)
 ORDER BY archived ASC, pinned DESC, updated_at_ms DESC
 LIMIT ?2";

const LIST_ACTIVE_SQL: &str =
    "SELECT slug, title, subtitle, kind, pinned, archived, revision, agent_id,
        json_array_length(blocks_json), created_at_ms, updated_at_ms
 FROM host_library_items
 WHERE (principal_id IS NULL OR principal_id = ?1) AND archived = 0
 ORDER BY archived ASC, pinned DESC, updated_at_ms DESC
 LIMIT ?2";

struct StoredRow {
    slug: String,
    principal_id: Option<String>,
    agent_id: Option<String>,
    title: String,
    subtitle: String,
    kind: String,
    pinned: bool,
    archived: bool,
    revision: u64,
    blocks_json: String,
    created_at_ms: i64,
    updated_at_ms: i64,
}

impl StoredRow {
    fn into_item(self) -> Result<LibraryItem, LibraryError> {
        let blocks: Vec<Block> = serde_json::from_str(&self.blocks_json)
            .map_err(|e| HostCatalogError::Invalid(format!("corrupt library blocks: {e}")))?;
        let kind = parse_stored_kind(&self.kind)?;
        Ok(LibraryItem {
            slug: self.slug,
            title: self.title,
            subtitle: self.subtitle,
            kind,
            pinned: self.pinned,
            archived: self.archived,
            revision: self.revision,
            agent_id: self.agent_id,
            blocks,
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
        })
    }

    fn check_owner(&self, principal: Option<Uuid>) -> Result<(), LibraryError> {
        let caller = principal.map(|id| id.to_string());
        match (&self.principal_id, &caller) {
            (None, _) => Ok(()),
            (Some(owner), Some(c)) if owner == c => Ok(()),
            (Some(_), _) => Err(LibraryError::PermissionDenied),
        }
    }
}

fn read_row(
    conn: &rusqlite::Connection,
    slug: &str,
) -> Result<Option<StoredRow>, HostCatalogError> {
    let row = conn
        .query_row(
            "SELECT slug, principal_id, agent_id, title, subtitle, kind, pinned, archived,
                    revision, blocks_json, created_at_ms, updated_at_ms
             FROM host_library_items WHERE slug = ?1",
            [slug],
            |row| {
                Ok(StoredRow {
                    slug: row.get(0)?,
                    principal_id: row.get(1)?,
                    agent_id: row.get(2)?,
                    title: row.get(3)?,
                    subtitle: row.get(4)?,
                    kind: row.get(5)?,
                    pinned: row.get::<_, i64>(6)? != 0,
                    archived: row.get::<_, i64>(7)? != 0,
                    revision: u64::try_from(row.get::<_, i64>(8)?).unwrap_or(1),
                    blocks_json: row.get(9)?,
                    created_at_ms: row.get(10)?,
                    updated_at_ms: row.get(11)?,
                })
            },
        )
        .optional()?;
    Ok(row)
}

pub(super) fn list_sync(
    database: &Path,
    principal: Option<Uuid>,
    include_archived: bool,
) -> Result<Vec<LibrarySummary>, LibraryError> {
    let db = catalog::open_read_only(database)?;
    let principal_text = principal.map(|id| id.to_string());
    let sql = if include_archived {
        LIST_ALL_SQL
    } else {
        LIST_ACTIVE_SQL
    };
    let mut stmt = db.prepare(sql).map_err(HostCatalogError::from)?;
    let rows = stmt
        .query_map(
            params![principal_text, i64::try_from(MAX_LIST_ITEMS).unwrap_or(200)],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)? != 0,
                    row.get::<_, i64>(5)? != 0,
                    u64::try_from(row.get::<_, i64>(6)?).unwrap_or(1),
                    row.get::<_, Option<String>>(7)?,
                    usize::try_from(row.get::<_, i64>(8)?).unwrap_or(0),
                    row.get::<_, i64>(9)?,
                    row.get::<_, i64>(10)?,
                ))
            },
        )
        .map_err(HostCatalogError::from)?;
    let mut out = Vec::new();
    for entry in rows {
        let (
            slug,
            title,
            subtitle,
            kind,
            pinned,
            archived,
            revision,
            agent_id,
            block_count,
            created_at_ms,
            updated_at_ms,
        ) = entry.map_err(HostCatalogError::from)?;
        out.push(LibrarySummary {
            slug,
            title,
            subtitle,
            kind: parse_stored_kind(&kind)?,
            pinned,
            archived,
            revision,
            agent_id,
            block_count,
            created_at_ms,
            updated_at_ms,
        });
    }
    Ok(out)
}

pub(super) fn get_sync(
    database: &Path,
    principal: Option<Uuid>,
    raw_slug: &str,
) -> Result<LibraryItem, LibraryError> {
    let slug = validate_slug(raw_slug)?;
    let db = catalog::open_read_only(database)?;
    let row = read_row(&db, &slug)?.ok_or(LibraryError::NotFound)?;
    row.check_owner(principal)?;
    row.into_item()
}

pub(super) fn upsert_sync(
    database: &Path,
    agent: Option<AgentId>,
    principal: Option<Uuid>,
    raw_slug: &str,
    mut upsert: LibraryUpsert,
) -> Result<LibraryItem, LibraryError> {
    let slug = validate_slug(raw_slug)?;
    let title = validate_title(&upsert.title)?;
    let subtitle = validate_subtitle(upsert.subtitle.as_deref())?;
    let blocks_json = validate::validate_and_normalize_blocks(&mut upsert.blocks)?;
    let agent_text = agent.map(|id| id.to_string());
    let principal_text = principal.map(|id| id.to_string());

    let mut db = catalog::open_verified(database)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(HostCatalogError::from)?;
    let now = now_ms();
    let existing = read_row(&tx, &slug)?;
    let write = WriteFields {
        slug: &slug,
        principal_text: principal_text.as_deref(),
        agent_text: agent_text.as_deref(),
        title: &title,
        subtitle: &subtitle,
        blocks_json: &blocks_json,
        now,
    };
    let meta = if let Some(row) = existing {
        update_existing_row(&tx, row, principal, &upsert, &write)?
    } else {
        insert_new_row(&tx, &upsert, &write)?
    };
    tx.commit().map_err(HostCatalogError::from)?;
    Ok(LibraryItem {
        slug,
        title,
        subtitle,
        kind: meta.kind,
        pinned: meta.pinned,
        archived: meta.archived,
        revision: meta.revision,
        agent_id: meta.stored_agent,
        blocks: upsert.blocks,
        created_at_ms: meta.created_at_ms,
        updated_at_ms: now,
    })
}

struct WriteFields<'a> {
    slug: &'a str,
    principal_text: Option<&'a str>,
    agent_text: Option<&'a str>,
    title: &'a str,
    subtitle: &'a str,
    blocks_json: &'a str,
    now: i64,
}

struct SavedMeta {
    revision: u64,
    created_at_ms: i64,
    kind: BoardKind,
    pinned: bool,
    archived: bool,
    stored_agent: Option<String>,
}

fn update_existing_row(
    tx: &rusqlite::Transaction<'_>,
    row: StoredRow,
    principal: Option<Uuid>,
    upsert: &LibraryUpsert,
    write: &WriteFields<'_>,
) -> Result<SavedMeta, LibraryError> {
    row.check_owner(principal)?;
    if let Some(expected) = upsert.expected_revision
        && row.revision != expected
    {
        return Err(LibraryError::RevisionConflict {
            current: row.revision,
        });
    }
    let (next_rev, next_rev_sql) = next_revision(row.revision)?;
    let kind = upsert.kind.unwrap_or(parse_stored_kind(&row.kind)?);
    let archived = upsert.archived.unwrap_or(row.archived);
    let pinned = resolve_pinned(upsert.pinned, row.pinned, archived)?;
    let stored_agent = write.agent_text.map(str::to_owned).or(row.agent_id);
    tx.execute(
        "UPDATE host_library_items
         SET agent_id = ?1, title = ?2, subtitle = ?3, kind = ?4,
             pinned = ?5, archived = ?6, revision = ?7,
             blocks_json = ?8, updated_at_ms = ?9
         WHERE slug = ?10",
        params![
            stored_agent,
            write.title,
            write.subtitle,
            kind.as_str(),
            i64::from(pinned),
            i64::from(archived),
            next_rev_sql,
            write.blocks_json,
            write.now,
            write.slug,
        ],
    )
    .map_err(HostCatalogError::from)?;
    Ok(SavedMeta {
        revision: next_rev,
        created_at_ms: row.created_at_ms,
        kind,
        pinned,
        archived,
        stored_agent,
    })
}

fn insert_new_row(
    tx: &rusqlite::Transaction<'_>,
    upsert: &LibraryUpsert,
    write: &WriteFields<'_>,
) -> Result<SavedMeta, LibraryError> {
    if let Some(expected) = upsert.expected_revision
        && expected != 0
    {
        return Err(LibraryError::RevisionConflict { current: 0 });
    }
    let kind = upsert.kind.unwrap_or_default();
    let archived = upsert.archived.unwrap_or(false);
    let pinned = resolve_pinned(upsert.pinned, false, archived)?;
    tx.execute(
        "INSERT INTO host_library_items(
             slug, principal_id, agent_id, title, subtitle, kind,
             pinned, archived, revision, blocks_json, created_at_ms, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, ?9, ?10, ?11)",
        params![
            write.slug,
            write.principal_text,
            write.agent_text,
            write.title,
            write.subtitle,
            kind.as_str(),
            i64::from(pinned),
            i64::from(archived),
            write.blocks_json,
            write.now,
            write.now,
        ],
    )
    .map_err(HostCatalogError::from)?;
    Ok(SavedMeta {
        revision: 1,
        created_at_ms: write.now,
        kind,
        pinned,
        archived,
        stored_agent: write.agent_text.map(str::to_owned),
    })
}

pub(super) fn patch_sync(
    database: &Path,
    agent: Option<AgentId>,
    principal: Option<Uuid>,
    raw_slug: &str,
    patch: LibraryPatch,
) -> Result<LibraryItem, LibraryError> {
    let slug = validate_slug(raw_slug)?;
    if patch.is_empty() {
        return Err(LibraryError::Invalid(
            "library patch requires at least one field to change".to_owned(),
        ));
    }
    if let Some(ref title) = patch.title {
        validate_title(title)?;
    }
    if let Some(ref sub) = patch.subtitle {
        validate_subtitle(Some(sub))?;
    }

    let mut db = catalog::open_verified(database)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(HostCatalogError::from)?;
    let row = read_row(&tx, &slug)?.ok_or(LibraryError::NotFound)?;
    row.check_owner(principal)?;
    if let Some(expected) = patch.expected_revision
        && row.revision != expected
    {
        return Err(LibraryError::RevisionConflict {
            current: row.revision,
        });
    }
    let mut item = row.into_item()?;
    patch::apply_patch(&mut item, patch)?;
    let blocks_json = validate::validate_and_normalize_blocks(&mut item.blocks)?;
    let (next_rev, next_rev_sql) = next_revision(item.revision)?;
    let now = now_ms();
    let stored_agent = agent.map(|id| id.to_string()).or(item.agent_id.clone());
    tx.execute(
        "UPDATE host_library_items
         SET agent_id = ?1, title = ?2, subtitle = ?3, kind = ?4,
             pinned = ?5, archived = ?6, revision = ?7,
             blocks_json = ?8, updated_at_ms = ?9
         WHERE slug = ?10",
        params![
            stored_agent,
            item.title,
            item.subtitle,
            item.kind.as_str(),
            i64::from(item.pinned),
            i64::from(item.archived),
            next_rev_sql,
            blocks_json,
            now,
            slug,
        ],
    )
    .map_err(HostCatalogError::from)?;
    tx.commit().map_err(HostCatalogError::from)?;
    item.revision = next_rev;
    item.agent_id = stored_agent;
    item.updated_at_ms = now;
    Ok(item)
}

pub(super) fn delete_sync(
    database: &Path,
    principal: Option<Uuid>,
    raw_slug: &str,
) -> Result<bool, LibraryError> {
    let slug = validate_slug(raw_slug)?;
    let principal_text = principal.map(|id| id.to_string());
    let mut db = catalog::open_verified(database)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(HostCatalogError::from)?;
    let removed = tx
        .execute(
            "DELETE FROM host_library_items
             WHERE slug = ?1 AND (principal_id IS NULL OR principal_id = ?2)",
            params![slug, principal_text],
        )
        .map_err(HostCatalogError::from)?;
    tx.commit().map_err(HostCatalogError::from)?;
    Ok(removed > 0)
}

fn parse_stored_kind(raw: &str) -> Result<BoardKind, LibraryError> {
    BoardKind::parse(raw)
        .map_err(|e| LibraryError::Catalog(HostCatalogError::Invalid(format!("corrupt kind: {e}"))))
}

fn next_revision(current: u64) -> Result<(u64, i64), LibraryError> {
    let next = current
        .checked_add(1)
        .ok_or_else(|| HostCatalogError::Invalid("library revision overflow".to_owned()))?;
    let sql = i64::try_from(next)
        .map_err(|_| HostCatalogError::Invalid("library revision overflow".to_owned()))?;
    Ok((next, sql))
}

fn resolve_pinned(
    requested: Option<bool>,
    existing: bool,
    archived: bool,
) -> Result<bool, LibraryError> {
    if archived {
        if requested == Some(true) {
            return Err(LibraryError::Invalid(
                "cannot pin an archived board; unarchive it first".to_owned(),
            ));
        }
        return Ok(false);
    }
    Ok(requested.unwrap_or(existing))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(i64::MAX)
}
