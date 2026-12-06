//! SQLite CRUD transactions for `host_library_items` with incarnation-scoped
//! revision tokens and `operation_id` receipts.

use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use renoa_kernel::AgentId;
use rusqlite::{OptionalExtension as _, TransactionBehavior, params};
use uuid::Uuid;

use crate::host::catalog::{self, HostCatalogError};

use super::{
    patch, receipts,
    schema::{Block, BoardKind, LibraryError, LibraryItem, LibraryPatch, LibraryUpsert, UpdatedBy},
    validate::{self, validate_slug, validate_subtitle, validate_title},
};

pub(super) fn revision_token(board_id: &str, seq: u64) -> String {
    format!("{board_id}:{seq}")
}

struct StoredRow {
    slug: String,
    board_id: String,
    principal_id: Option<String>,
    agent_id: Option<String>,
    title: String,
    subtitle: String,
    kind: String,
    pinned: bool,
    archived: bool,
    revision: u64,
    blocks_json: String,
    updated_by: String,
    created_at_ms: i64,
    updated_at_ms: i64,
}

impl StoredRow {
    fn revision_token(&self) -> String {
        revision_token(&self.board_id, self.revision)
    }

    fn into_item(self) -> Result<LibraryItem, LibraryError> {
        let blocks: Vec<Block> = serde_json::from_str(&self.blocks_json)
            .map_err(|e| HostCatalogError::Invalid(format!("corrupt library blocks: {e}")))?;
        let kind = parse_stored_kind(&self.kind)?;
        let updated_by = parse_stored_updated_by(&self.updated_by)?;
        let revision = self.revision_token();
        Ok(LibraryItem {
            slug: self.slug,
            title: self.title,
            subtitle: self.subtitle,
            kind,
            pinned: self.pinned,
            archived: self.archived,
            revision,
            agent_id: self.agent_id,
            updated_by,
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
            "SELECT slug, board_id, principal_id, agent_id, title, subtitle, kind,
                    pinned, archived, revision, blocks_json, updated_by, created_at_ms, updated_at_ms
             FROM host_library_items WHERE slug = ?1",
            [slug],
            |row| {
                Ok(StoredRow {
                    slug: row.get(0)?,
                    board_id: row.get(1)?,
                    principal_id: row.get(2)?,
                    agent_id: row.get(3)?,
                    title: row.get(4)?,
                    subtitle: row.get(5)?,
                    kind: row.get(6)?,
                    pinned: row.get::<_, i64>(7)? != 0,
                    archived: row.get::<_, i64>(8)? != 0,
                    revision: u64::try_from(row.get::<_, i64>(9)?).unwrap_or(1),
                    blocks_json: row.get(10)?,
                    updated_by: row.get(11)?,
                    created_at_ms: row.get(12)?,
                    updated_at_ms: row.get(13)?,
                })
            },
        )
        .optional()?;
    Ok(row)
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
    let op_id = receipts::validate_operation_id(upsert.operation_id)?;
    let req_hash = op_id
        .map(|_| receipts::request_hash("upsert", &slug, &upsert))
        .transpose()?;
    let title = validate_title(&upsert.title)?;
    let subtitle = validate_subtitle(upsert.subtitle.as_deref())?;
    let blocks_json = validate::validate_and_normalize_blocks(&mut upsert.blocks)?;
    let agent_text = agent.map(|id| id.to_string());
    let principal_text = principal.map(|id| id.to_string());

    let mut db = catalog::open_verified(database)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(HostCatalogError::from)?;
    if let (Some(id), Some(hash)) = (op_id, req_hash.as_deref())
        && let Some(replayed) = receipts::lookup(&tx, id, principal_text.as_deref(), hash)?
    {
        return Ok(replayed);
    }
    let now = now_ms();
    let updated_by = editor_of(agent);
    let existing = read_row(&tx, &slug)?;
    let write = WriteFields {
        slug: &slug,
        principal_text: principal_text.as_deref(),
        agent_text: agent_text.as_deref(),
        title: &title,
        subtitle: &subtitle,
        blocks_json: &blocks_json,
        updated_by,
        now,
    };
    let meta = if let Some(row) = existing {
        update_existing_row(&tx, row, principal, &upsert, &write)?
    } else {
        insert_new_row(&tx, &upsert, &write)?
    };
    let item = LibraryItem {
        slug,
        title,
        subtitle,
        kind: meta.kind,
        pinned: meta.pinned,
        archived: meta.archived,
        revision: meta.revision,
        agent_id: meta.stored_agent,
        updated_by,
        blocks: upsert.blocks,
        created_at_ms: meta.created_at_ms,
        updated_at_ms: now,
    };
    if let (Some(id), Some(hash)) = (op_id, req_hash.as_deref()) {
        receipts::record(&tx, id, principal_text.as_deref(), hash, &item, now)?;
    }
    tx.commit().map_err(HostCatalogError::from)?;
    Ok(item)
}

struct WriteFields<'a> {
    slug: &'a str,
    principal_text: Option<&'a str>,
    agent_text: Option<&'a str>,
    title: &'a str,
    subtitle: &'a str,
    blocks_json: &'a str,
    updated_by: UpdatedBy,
    now: i64,
}

struct SavedMeta {
    revision: String,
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
    let current = row.revision_token();
    if upsert.expected_revision.as_deref() != Some(current.as_str()) {
        return Err(LibraryError::RevisionConflict {
            current: Some(current),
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
             blocks_json = ?8, updated_by = ?9, updated_at_ms = ?10
         WHERE slug = ?11",
        params![
            stored_agent,
            write.title,
            write.subtitle,
            kind.as_str(),
            i64::from(pinned),
            i64::from(archived),
            next_rev_sql,
            write.blocks_json,
            write.updated_by.as_str(),
            write.now,
            write.slug,
        ],
    )
    .map_err(HostCatalogError::from)?;
    Ok(SavedMeta {
        revision: revision_token(&row.board_id, next_rev),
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
    if let Some(ref expected) = upsert.expected_revision
        && !expected.is_empty()
    {
        return Err(LibraryError::RevisionConflict { current: None });
    }
    let board_id = Uuid::new_v4().to_string();
    let kind = upsert.kind.unwrap_or_default();
    let archived = upsert.archived.unwrap_or(false);
    let pinned = resolve_pinned(upsert.pinned, false, archived)?;
    tx.execute(
        "INSERT INTO host_library_items(
             slug, board_id, principal_id, agent_id, title, subtitle, kind,
             pinned, archived, revision, blocks_json, updated_by, created_at_ms, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 1, ?10, ?11, ?12, ?13)",
        params![
            write.slug,
            board_id,
            write.principal_text,
            write.agent_text,
            write.title,
            write.subtitle,
            kind.as_str(),
            i64::from(pinned),
            i64::from(archived),
            write.blocks_json,
            write.updated_by.as_str(),
            write.now,
            write.now,
        ],
    )
    .map_err(HostCatalogError::from)?;
    Ok(SavedMeta {
        revision: revision_token(&board_id, 1),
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
    let op_id = receipts::validate_operation_id(patch.operation_id)?;
    let req_hash = op_id
        .map(|_| receipts::request_hash("patch", &slug, &patch))
        .transpose()?;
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
    let principal_text = principal.map(|id| id.to_string());

    let mut db = catalog::open_verified(database)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(HostCatalogError::from)?;
    if let (Some(id), Some(hash)) = (op_id, req_hash.as_deref())
        && let Some(replayed) = receipts::lookup(&tx, id, principal_text.as_deref(), hash)?
    {
        return Ok(replayed);
    }
    let row = read_row(&tx, &slug)?.ok_or(LibraryError::NotFound)?;
    row.check_owner(principal)?;
    let current = row.revision_token();
    if let Some(ref expected) = patch.expected_revision
        && expected != &current
    {
        return Err(LibraryError::RevisionConflict {
            current: Some(current),
        });
    }
    let board_id = row.board_id.clone();
    let (next_rev, next_rev_sql) = next_revision(row.revision)?;
    let mut item = row.into_item()?;
    patch::apply_patch(&mut item, patch)?;
    let blocks_json = validate::validate_and_normalize_blocks(&mut item.blocks)?;
    let now = now_ms();
    let updated_by = editor_of(agent);
    let stored_agent = agent.map(|id| id.to_string()).or(item.agent_id.clone());
    tx.execute(
        "UPDATE host_library_items
         SET agent_id = ?1, title = ?2, subtitle = ?3, kind = ?4,
             pinned = ?5, archived = ?6, revision = ?7,
             blocks_json = ?8, updated_by = ?9, updated_at_ms = ?10
         WHERE slug = ?11",
        params![
            stored_agent,
            item.title,
            item.subtitle,
            item.kind.as_str(),
            i64::from(item.pinned),
            i64::from(item.archived),
            next_rev_sql,
            blocks_json,
            updated_by.as_str(),
            now,
            slug,
        ],
    )
    .map_err(HostCatalogError::from)?;
    item.revision = revision_token(&board_id, next_rev);
    item.agent_id = stored_agent;
    item.updated_by = updated_by;
    item.updated_at_ms = now;
    if let (Some(id), Some(hash)) = (op_id, req_hash.as_deref()) {
        receipts::record(&tx, id, principal_text.as_deref(), hash, &item, now)?;
    }
    tx.commit().map_err(HostCatalogError::from)?;
    Ok(item)
}

pub(super) fn delete_sync(
    database: &Path,
    principal: Option<Uuid>,
    raw_slug: &str,
    operation_id: Option<Uuid>,
    expected_revision: Option<&str>,
) -> Result<bool, LibraryError> {
    let slug = validate_slug(raw_slug)?;
    let op_id = receipts::validate_operation_id(operation_id)?;
    let req_hash = op_id
        .map(|_| receipts::request_hash("delete", &slug, &expected_revision))
        .transpose()?;
    let principal_text = principal.map(|id| id.to_string());
    let mut db = catalog::open_verified(database)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(HostCatalogError::from)?;
    if let (Some(id), Some(hash)) = (op_id, req_hash.as_deref())
        && let Some(replayed) = receipts::lookup(&tx, id, principal_text.as_deref(), hash)?
    {
        return Ok(replayed);
    }
    if let Some(expected) = expected_revision
        && let Some((board_id, rev)) = tx
            .query_row(
                "SELECT board_id, revision FROM host_library_items
                 WHERE slug = ?1 AND (principal_id IS NULL OR principal_id = ?2)",
                params![slug, principal_text],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()
            .map_err(HostCatalogError::from)?
    {
        let current = revision_token(&board_id, u64::try_from(rev).unwrap_or(1));
        if current != expected {
            return Err(LibraryError::RevisionConflict {
                current: Some(current),
            });
        }
    }
    let removed = tx
        .execute(
            "DELETE FROM host_library_items
             WHERE slug = ?1 AND (principal_id IS NULL OR principal_id = ?2)",
            params![slug, principal_text],
        )
        .map_err(HostCatalogError::from)?;
    let deleted = removed > 0;
    if let (Some(id), Some(hash)) = (op_id, req_hash.as_deref()) {
        receipts::record(&tx, id, principal_text.as_deref(), hash, &deleted, now_ms())?;
    }
    tx.commit().map_err(HostCatalogError::from)?;
    Ok(deleted)
}

pub(super) fn parse_stored_kind(raw: &str) -> Result<BoardKind, LibraryError> {
    BoardKind::parse(raw)
        .map_err(|e| LibraryError::Catalog(HostCatalogError::Invalid(format!("corrupt kind: {e}"))))
}

pub(super) fn parse_stored_updated_by(raw: &str) -> Result<UpdatedBy, LibraryError> {
    UpdatedBy::parse(raw).map_err(|e| {
        LibraryError::Catalog(HostCatalogError::Invalid(format!(
            "corrupt updated_by: {e}"
        )))
    })
}

const fn editor_of(agent: Option<AgentId>) -> UpdatedBy {
    if agent.is_some() {
        UpdatedBy::Agent
    } else {
        UpdatedBy::Owner
    }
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
