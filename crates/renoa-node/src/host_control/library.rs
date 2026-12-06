//! Living boards read, replaced, patched, and deleted directly through the
//! owner's Host routes without waking an agent.

use renoa_local::{
    Library, LibraryDelete, LibraryError, LibraryPatch, LibraryUpsert, MAX_BLOCKS_BYTES,
};
use renoa_protocol::PrincipalId;
use serde_json::json;

use super::reply::{BAD_REQUEST, CONFLICT, NOT_FOUND, Reply, UNAVAILABLE, log};

/// Full board PUT carries up to `MAX_BLOCKS_BYTES` of blocks plus envelope fields.
pub(super) const UPSERT_BODY_LIMIT: usize = MAX_BLOCKS_BYTES + 8 * 1024;
pub(super) const UPSERT_HINT: &str =
    "Send an operation_id, title, and blocks as a library board JSON object.";
pub(super) const PATCH_HINT: &str = "Send an operation_id and at least one library patch field (such as pinned, archived, toggle_item, or add_item).";
pub(super) const DELETE_HINT: &str = "Send an operation_id as JSON.";

pub(super) async fn list(library: &Library, principal: PrincipalId, cursor: Option<&str>) -> Reply {
    match library.list(Some(principal.as_uuid()), true, cursor).await {
        Ok(page) => Reply::json(&page),
        Err(error) => failure(&error),
    }
}

pub(super) async fn get(library: &Library, principal: PrincipalId, slug: &str) -> Reply {
    match library.get(Some(principal.as_uuid()), slug).await {
        Ok(item) => Reply::json(&item),
        Err(error) => failure(&error),
    }
}

pub(super) async fn upsert(
    library: &Library,
    principal: PrincipalId,
    slug: &str,
    request: LibraryUpsert,
) -> Reply {
    if request.operation_id.is_none() {
        return Reply::failure(
            BAD_REQUEST,
            "invalid_request",
            "operation_id is required; send a new UUID for this change.",
        );
    }
    match library
        .upsert(None, Some(principal.as_uuid()), slug, request)
        .await
    {
        Ok(item) => Reply::json(&item),
        Err(LibraryError::PermissionDenied) => Reply::failure(
            CONFLICT,
            "library_conflict",
            "That library slug is unavailable.",
        ),
        Err(error) => failure(&error),
    }
}

pub(super) async fn patch(
    library: &Library,
    principal: PrincipalId,
    slug: &str,
    request: LibraryPatch,
) -> Reply {
    if request.operation_id.is_none() {
        return Reply::failure(
            BAD_REQUEST,
            "invalid_request",
            "operation_id is required; send a new UUID for this change.",
        );
    }
    match library
        .patch(None, Some(principal.as_uuid()), slug, request)
        .await
    {
        Ok(item) => Reply::json(&item),
        Err(error) => failure(&error),
    }
}

pub(super) async fn delete(
    library: &Library,
    principal: PrincipalId,
    slug: &str,
    request: LibraryDelete,
) -> Reply {
    if request.operation_id.is_none() {
        return Reply::failure(
            BAD_REQUEST,
            "invalid_request",
            "operation_id is required; send a new UUID for this change.",
        );
    }
    match library
        .delete(
            Some(principal.as_uuid()),
            slug,
            request.operation_id,
            request.expected_revision.as_deref(),
        )
        .await
    {
        Ok(deleted) => Reply::json(&json!({ "slug": slug, "deleted": deleted })),
        Err(error) => failure(&error),
    }
}

fn failure(error: &LibraryError) -> Reply {
    match error {
        LibraryError::Invalid(_) => {
            Reply::failure(BAD_REQUEST, "invalid_request", &error.to_string())
        }
        LibraryError::NotFound | LibraryError::PermissionDenied => Reply::failure(
            NOT_FOUND,
            "library_not_found",
            "No library board exists with that slug.",
        ),
        LibraryError::RevisionConflict { .. } => {
            Reply::failure(CONFLICT, "revision_conflict", &error.to_string())
        }
        LibraryError::OperationReused(_) => {
            Reply::failure(CONFLICT, "operation_conflict", &error.to_string())
        }
        LibraryError::Catalog(_) | LibraryError::Background(_) | _ => {
            log("library", &error.to_string());
            Reply::failure(
                UNAVAILABLE,
                "host_unavailable",
                "The library could not be reached. Try again in a moment.",
            )
        }
    }
}
