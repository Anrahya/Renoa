//! `library`: single generic Host-native tool for durable living boards
//! (recipes, shopping carts, weekly trackers, research briefs).

#[cfg(test)]
mod tests;

use std::sync::Arc;

use renoa_agent::{
    BoxFuture, ContentBlock, Tool, ToolCall, ToolError, ToolOutput, ToolSpec, ToolUpdates,
};
use serde::Deserialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::OwnerTurn;
use crate::{
    library::{
        AddChecklistItem, Block, BlockItemRef, BoardKind, ChecklistItem, LedgerEntry, Library,
        LibraryError, LibraryPatch, LibraryUpsert, ToggleChecklistItem, UpsertLedgerEntry,
    },
    tool_input::decode,
};

pub(crate) const TOOL: &str = "library";

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Input {
    List {
        #[serde(default)]
        include_archived: Option<bool>,
        #[serde(default)]
        cursor: Option<String>,
    },
    Get {
        slug: String,
    },
    Upsert {
        slug: String,
        title: String,
        #[serde(default)]
        subtitle: Option<String>,
        #[serde(default)]
        kind: Option<BoardKind>,
        #[serde(default)]
        pinned: Option<bool>,
        #[serde(default)]
        archived: Option<bool>,
        #[serde(default)]
        expected_revision: Option<String>,
        #[serde(default)]
        blocks: Vec<Block>,
    },
    Append {
        slug: String,
        block_id: String,
        #[serde(default)]
        block_title: Option<String>,
        #[serde(default)]
        expected_revision: Option<String>,
        #[serde(default)]
        item: Option<ChecklistItem>,
        #[serde(default)]
        entry: Option<LedgerEntry>,
    },
    Patch {
        slug: String,
        #[serde(default)]
        expected_revision: Option<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        subtitle: Option<String>,
        #[serde(default)]
        kind: Option<BoardKind>,
        #[serde(default)]
        pinned: Option<bool>,
        #[serde(default)]
        archived: Option<bool>,
        #[serde(default)]
        toggle_item: Option<ToggleChecklistItem>,
        #[serde(default)]
        remove_item: Option<BlockItemRef>,
        #[serde(default)]
        clear_checked: Option<String>,
        #[serde(default)]
        remove_entry: Option<BlockItemRef>,
    },
    Delete {
        slug: String,
    },
}

pub(super) struct LibraryTool {
    pub(super) turn: Arc<OwnerTurn>,
    pub(super) spec: ToolSpec,
}

pub(super) fn spec() -> ToolSpec {
    ToolSpec {
        name: TOOL.to_owned(),
        description: "Save and update durable living boards in the owner's Library (recipes, shopping lists, weekly trackers, research briefs) so information stays structured outside chat scrollback and the owner can edit it directly. Actions: list, get, upsert, append, patch, delete. Use kind \"reused\" for ongoing collections (food-safety, recipes, shopping-cart) and \"brief\" for one-off research. Blocks: checklist, entries, metrics, table, chart (area/line/bar/candlestick/pie), markdown. Use append with a stable item.id or entry.id to add to an existing board without rewriting it."
            .to_owned(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "get", "upsert", "append", "patch", "delete"]
                },
                "slug": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 63,
                    "description": "Board slug (lowercase letters, digits, hyphens). Required for get, upsert, append, patch, delete."
                },
                "include_archived": { "type": "boolean" },
                "cursor": { "type": "string", "description": "Pagination cursor returned by a previous list call." },
                "title": { "type": "string", "minLength": 1, "maxLength": 120 },
                "subtitle": { "type": "string", "maxLength": 200 },
                "kind": { "type": "string", "enum": ["reused", "brief"] },
                "pinned": { "type": "boolean" },
                "archived": { "type": "boolean" },
                "expected_revision": { "type": "string", "description": "Opaque revision token from a prior get/list (or empty string on upsert to require creation)." },
                "blocks": {
                    "type": "array",
                    "description": "Typed blocks for upsert: {type: \"checklist\"|\"entries\"|\"metrics\"|\"table\"|\"chart\"|\"markdown\", id?, title?, ...}."
                },
                "block_id": { "type": "string", "description": "Target block id for append." },
                "block_title": { "type": "string", "description": "Optional block title if append creates the block." },
                "item": { "type": "object", "description": "ChecklistItem {id?, label, meta?, amount?, checked?} for append." },
                "entry": { "type": "object", "description": "LedgerEntry {id?, title, subtitle?, status?, status_label?, fields?, body?, date?} for append." },
                "toggle_item": { "type": "object", "description": "{block_id, item_id, checked} for patch." },
                "remove_item": { "type": "object", "description": "{block_id, item_id} for patch." },
                "clear_checked": { "type": "string", "description": "Checklist block_id whose checked items to clear." },
                "remove_entry": { "type": "object", "description": "{block_id, item_id} for patch." }
            },
            "required": ["action"],
            "additionalProperties": false
        }),
    }
}

impl Tool for LibraryTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn execute(
        &self,
        call: ToolCall,
        cancellation: CancellationToken,
        _updates: ToolUpdates,
    ) -> BoxFuture<'_, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            if call.name != TOOL {
                return Err(ToolError::invalid_input(format!(
                    "tool binding `{TOOL}` cannot execute call for `{}`",
                    call.name
                )));
            }
            let input: Input = decode(call.arguments)?;
            if cancellation.is_cancelled() {
                return Err(ToolError::cancelled(
                    format!("{TOOL} was cancelled before making changes"),
                    false,
                ));
            }
            let turn = Arc::clone(&self.turn);
            run_action(&turn, input).await
        })
    }
}

async fn run_action(turn: &OwnerTurn, input: Input) -> Result<ToolOutput, ToolError> {
    let library = Library::from_database(&turn.database);
    match input {
        Input::List {
            include_archived,
            cursor,
        } => run_list(&library, turn, include_archived, cursor.as_deref()).await,
        Input::Get { slug } => {
            let item = library
                .get(turn.principal, &slug)
                .await
                .map_err(|e| map_error(&e, false))?;
            let encoded =
                serde_json::to_string(&item).map_err(|e| ToolError::internal(e.to_string()))?;
            Ok(ToolOutput::text(encoded))
        }
        Input::Upsert {
            slug,
            title,
            subtitle,
            kind,
            pinned,
            archived,
            expected_revision,
            blocks,
        } => {
            run_upsert(
                &library,
                turn,
                &slug,
                LibraryUpsert {
                    operation_id: None,
                    title,
                    subtitle,
                    kind,
                    pinned,
                    archived,
                    expected_revision,
                    blocks,
                },
            )
            .await
        }
        Input::Append {
            slug,
            block_id,
            block_title,
            expected_revision,
            item,
            entry,
        } => {
            run_append(
                &library,
                turn,
                &slug,
                &block_id,
                block_title,
                expected_revision,
                item,
                entry,
            )
            .await
        }
        Input::Patch {
            slug,
            expected_revision,
            title,
            subtitle,
            kind,
            pinned,
            archived,
            toggle_item,
            remove_item,
            clear_checked,
            remove_entry,
        } => {
            run_patch(
                &library,
                turn,
                &slug,
                LibraryPatch {
                    expected_revision,
                    title,
                    subtitle,
                    kind,
                    pinned,
                    archived,
                    toggle_item,
                    remove_item,
                    clear_checked,
                    remove_entry,
                    ..LibraryPatch::default()
                },
            )
            .await
        }
        Input::Delete { slug } => run_delete(&library, turn, &slug).await,
    }
}

async fn run_upsert(
    library: &Library,
    turn: &OwnerTurn,
    slug: &str,
    upsert: LibraryUpsert,
) -> Result<ToolOutput, ToolError> {
    let saved = library
        .upsert(Some(turn.agent), turn.principal, slug, upsert)
        .await
        .map_err(|e| map_error(&e, true))?;
    Ok(ToolOutput::text(format!(
        "Saved [{}](renoa-library:{}) (rev {}, {} blocks).",
        saved.title,
        saved.slug,
        saved.revision,
        saved.blocks.len()
    )))
}

async fn run_patch(
    library: &Library,
    turn: &OwnerTurn,
    slug: &str,
    patch: LibraryPatch,
) -> Result<ToolOutput, ToolError> {
    let saved = library
        .patch(Some(turn.agent), turn.principal, slug, patch)
        .await
        .map_err(|e| map_error(&e, false))?;
    Ok(ToolOutput::text(format!(
        "Updated [{}](renoa-library:{}) (rev {}).",
        saved.title, saved.slug, saved.revision
    )))
}

async fn run_delete(
    library: &Library,
    turn: &OwnerTurn,
    slug: &str,
) -> Result<ToolOutput, ToolError> {
    let removed = library
        .delete(turn.principal, slug, None)
        .await
        .map_err(|e| map_error(&e, false))?;
    if removed {
        Ok(ToolOutput::text(format!("Deleted library board `{slug}`.")))
    } else {
        Ok(ToolOutput::text(format!(
            "No library board named `{slug}` existed."
        )))
    }
}

async fn run_list(
    library: &Library,
    turn: &OwnerTurn,
    include_archived: Option<bool>,
    cursor: Option<&str>,
) -> Result<ToolOutput, ToolError> {
    let page = library
        .list(turn.principal, include_archived.unwrap_or(false), cursor)
        .await
        .map_err(|e| map_error(&e, false))?;
    if page.items.is_empty() {
        return Ok(ToolOutput::text("Library is empty."));
    }
    let mut lines: Vec<String> = page
        .items
        .into_iter()
        .map(|b| {
            let pin = if b.pinned { " [pinned]" } else { "" };
            let arch = if b.archived { " [archived]" } else { "" };
            let sub = if b.subtitle.is_empty() {
                String::new()
            } else {
                format!(" — {}", b.subtitle)
            };
            format!(
                "- [{}](renoa-library:{}) ({}, rev {}, {} blocks){pin}{arch}{sub}",
                b.title,
                b.slug,
                b.kind.as_str(),
                b.revision,
                b.block_count
            )
        })
        .collect();
    if let Some(next) = page.next_cursor {
        lines.push(format!("Next page cursor: {next}"));
    }
    Ok(ToolOutput::text(lines.join("\n")))
}

#[allow(clippy::too_many_arguments)]
async fn run_append(
    library: &Library,
    turn: &OwnerTurn,
    slug: &str,
    block_id: &str,
    block_title: Option<String>,
    expected_revision: Option<String>,
    item: Option<ChecklistItem>,
    entry: Option<LedgerEntry>,
) -> Result<ToolOutput, ToolError> {
    let block_id = block_id.trim().to_owned();
    if block_id.is_empty() {
        return Err(ToolError::invalid_input(
            r#"library action "append" requires a non-empty "block_id"."#,
        ));
    }
    let patch = match (item, entry) {
        (Some(item), None) => LibraryPatch {
            expected_revision,
            add_item: Some(AddChecklistItem {
                block_id,
                block_title,
                item,
            }),
            ..LibraryPatch::default()
        },
        (None, Some(entry)) => LibraryPatch {
            expected_revision,
            upsert_entry: Some(UpsertLedgerEntry {
                block_id,
                block_title,
                entry,
            }),
            ..LibraryPatch::default()
        },
        _ => {
            return Err(ToolError::invalid_input(
                r#"library action "append" requires exactly one of "item" (checklist) or "entry" (entries)."#,
            ));
        }
    };
    let saved = library
        .patch(Some(turn.agent), turn.principal, slug, patch)
        .await
        .map_err(|e| map_error(&e, false))?;
    Ok(ToolOutput::text(format!(
        "Updated [{}](renoa-library:{}) (rev {}).",
        saved.title, saved.slug, saved.revision
    )))
}

fn map_error(error: &LibraryError, is_upsert: bool) -> ToolError {
    match error {
        LibraryError::Invalid(msg) => ToolError::invalid_input(msg.clone()),
        LibraryError::NotFound => ToolError::invalid_input(LibraryError::NotFound.to_string()),
        LibraryError::PermissionDenied if is_upsert => {
            ToolError::permission_denied("That library slug is unavailable.")
        }
        LibraryError::PermissionDenied => {
            ToolError::invalid_input(LibraryError::NotFound.to_string())
        }
        LibraryError::RevisionConflict { .. } | LibraryError::OperationReused(_) => {
            ToolError::invalid_input(error.to_string())
        }
        LibraryError::Catalog(_) | LibraryError::Background(_) => {
            renoa_telemetry::event(
                "renoa.host",
                "warn",
                "library_tool_failed",
                &json!({ "error": error.to_string() }),
            );
            ToolError::unavailable("The library could not be updated just now. Retry in a moment.")
        }
    }
}

trait ToolOutputText {
    fn text(text: impl Into<String>) -> Self;
}

impl ToolOutputText for ToolOutput {
    fn text(text: impl Into<String>) -> Self {
        Self {
            content: vec![ContentBlock::text(text.into())],
            details: None,
            is_error: false,
            closing: None,
        }
    }
}
