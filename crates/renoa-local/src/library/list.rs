//! Deterministic keyset-paginated listing for `host_library_items`.

use std::path::Path;

use rusqlite::params;
use uuid::Uuid;

use crate::host::catalog::{self, HostCatalogError};

use super::{
    schema::{LibraryError, LibraryPage, LibrarySummary, MAX_LIST_ITEMS},
    store::{parse_stored_kind, parse_stored_updated_by, revision_token},
    validate::validate_slug,
};

const LIST_ALL_FIRST_SQL: &str =
    "SELECT slug, board_id, title, subtitle, kind, pinned, archived, revision, agent_id,
            updated_by, json_array_length(blocks_json), created_at_ms, updated_at_ms
     FROM host_library_items
     WHERE (principal_id IS NULL OR principal_id = ?1)
     ORDER BY archived ASC, pinned DESC, updated_at_ms DESC, slug ASC
     LIMIT ?2";

const LIST_ACTIVE_FIRST_SQL: &str =
    "SELECT slug, board_id, title, subtitle, kind, pinned, archived, revision, agent_id,
            updated_by, json_array_length(blocks_json), created_at_ms, updated_at_ms
     FROM host_library_items
     WHERE (principal_id IS NULL OR principal_id = ?1) AND archived = 0
     ORDER BY archived ASC, pinned DESC, updated_at_ms DESC, slug ASC
     LIMIT ?2";

const LIST_ALL_AFTER_SQL: &str =
    "SELECT slug, board_id, title, subtitle, kind, pinned, archived, revision, agent_id,
            updated_by, json_array_length(blocks_json), created_at_ms, updated_at_ms
     FROM host_library_items
     WHERE (principal_id IS NULL OR principal_id = ?1)
       AND (
           archived > ?3
           OR (archived = ?3 AND pinned < ?4)
           OR (archived = ?3 AND pinned = ?4 AND updated_at_ms < ?5)
           OR (archived = ?3 AND pinned = ?4 AND updated_at_ms = ?5 AND slug > ?6)
       )
     ORDER BY archived ASC, pinned DESC, updated_at_ms DESC, slug ASC
     LIMIT ?2";

const LIST_ACTIVE_AFTER_SQL: &str =
    "SELECT slug, board_id, title, subtitle, kind, pinned, archived, revision, agent_id,
            updated_by, json_array_length(blocks_json), created_at_ms, updated_at_ms
     FROM host_library_items
     WHERE (principal_id IS NULL OR principal_id = ?1) AND archived = 0
       AND (
           archived > ?3
           OR (archived = ?3 AND pinned < ?4)
           OR (archived = ?3 AND pinned = ?4 AND updated_at_ms < ?5)
           OR (archived = ?3 AND pinned = ?4 AND updated_at_ms = ?5 AND slug > ?6)
       )
     ORDER BY archived ASC, pinned DESC, updated_at_ms DESC, slug ASC
     LIMIT ?2";

struct Cursor {
    archived: i64,
    pinned: i64,
    updated_at_ms: i64,
    slug: String,
}

impl Cursor {
    fn encode(summary: &LibrarySummary) -> String {
        format!(
            "{}:{}:{}:{}",
            i64::from(summary.archived),
            i64::from(summary.pinned),
            summary.updated_at_ms,
            summary.slug
        )
    }

    fn parse(raw: &str) -> Result<Self, LibraryError> {
        let mut parts = raw.splitn(4, ':');
        let archived = parse_flag(parts.next(), "archived")?;
        let pinned = parse_flag(parts.next(), "pinned")?;
        if archived == 1 && pinned == 1 {
            return Err(LibraryError::Invalid("invalid library cursor".to_owned()));
        }
        let updated_at_ms: i64 = parts
            .next()
            .ok_or_else(|| LibraryError::Invalid("invalid library cursor".to_owned()))?
            .parse()
            .map_err(|_| LibraryError::Invalid("invalid library cursor".to_owned()))?;
        let slug = validate_slug(
            parts
                .next()
                .ok_or_else(|| LibraryError::Invalid("invalid library cursor".to_owned()))?,
        )
        .map_err(|_| LibraryError::Invalid("invalid library cursor".to_owned()))?;
        Ok(Self {
            archived,
            pinned,
            updated_at_ms,
            slug,
        })
    }
}

fn parse_flag(raw: Option<&str>, _name: &str) -> Result<i64, LibraryError> {
    match raw {
        Some("0") => Ok(0),
        Some("1") => Ok(1),
        _ => Err(LibraryError::Invalid("invalid library cursor".to_owned())),
    }
}

type SummaryRow = (
    String,
    String,
    String,
    String,
    String,
    bool,
    bool,
    u64,
    Option<String>,
    String,
    usize,
    i64,
    i64,
);

fn map_summary_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SummaryRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get::<_, i64>(5)? != 0,
        row.get::<_, i64>(6)? != 0,
        u64::try_from(row.get::<_, i64>(7)?).unwrap_or(1),
        row.get(8)?,
        row.get(9)?,
        usize::try_from(row.get::<_, i64>(10)?).unwrap_or(0),
        row.get(11)?,
        row.get(12)?,
    ))
}

pub(super) fn list_sync(
    database: &Path,
    principal: Option<Uuid>,
    include_archived: bool,
    cursor: Option<&str>,
    page_size: Option<usize>,
) -> Result<LibraryPage, LibraryError> {
    let parsed_cursor = cursor.map(Cursor::parse).transpose()?;
    let limit = page_size.unwrap_or(MAX_LIST_ITEMS).clamp(1, MAX_LIST_ITEMS);
    let fetch_limit = i64::try_from(limit.saturating_add(1)).unwrap_or(201);
    let principal_text = principal.map(|id| id.to_string());

    let db = catalog::open_read_only(database)?;
    let raw_rows: Vec<SummaryRow> = if let Some(c) = parsed_cursor {
        let sql = if include_archived {
            LIST_ALL_AFTER_SQL
        } else {
            LIST_ACTIVE_AFTER_SQL
        };
        let mut stmt = db.prepare(sql).map_err(HostCatalogError::from)?;
        let rows = stmt
            .query_map(
                params![
                    principal_text,
                    fetch_limit,
                    c.archived,
                    c.pinned,
                    c.updated_at_ms,
                    c.slug
                ],
                map_summary_row,
            )
            .map_err(HostCatalogError::from)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(HostCatalogError::from)?
    } else {
        let sql = if include_archived {
            LIST_ALL_FIRST_SQL
        } else {
            LIST_ACTIVE_FIRST_SQL
        };
        let mut stmt = db.prepare(sql).map_err(HostCatalogError::from)?;
        let rows = stmt
            .query_map(params![principal_text, fetch_limit], map_summary_row)
            .map_err(HostCatalogError::from)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(HostCatalogError::from)?
    };

    let has_more = raw_rows.len() > limit;
    let mut items = Vec::with_capacity(raw_rows.len().min(limit));
    for (
        slug,
        board_id,
        title,
        subtitle,
        kind,
        pinned,
        archived,
        rev_seq,
        agent_id,
        updated_by,
        block_count,
        created_at_ms,
        updated_at_ms,
    ) in raw_rows.into_iter().take(limit)
    {
        items.push(LibrarySummary {
            slug,
            title,
            subtitle,
            kind: parse_stored_kind(&kind)?,
            pinned,
            archived,
            revision: revision_token(&board_id, rev_seq),
            agent_id,
            updated_by: parse_stored_updated_by(&updated_by)?,
            block_count,
            created_at_ms,
            updated_at_ms,
        });
    }
    let next_cursor = if has_more {
        items.last().map(Cursor::encode)
    } else {
        None
    };
    Ok(LibraryPage { items, next_cursor })
}
