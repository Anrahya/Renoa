//! Durable idempotency receipts for Library mutations (`host_library_operations`).

use rusqlite::{OptionalExtension as _, Transaction, params};
use serde::{Serialize, de::DeserializeOwned};
use uuid::Uuid;

use crate::{host::catalog::HostCatalogError, workspace::hex_sha256};

use super::schema::LibraryError;

pub(super) fn validate_operation_id(op_id: Option<Uuid>) -> Result<Option<Uuid>, LibraryError> {
    if let Some(id) = op_id
        && id.is_nil()
    {
        return Err(LibraryError::Invalid(
            "operation_id is nil; send a new UUID for this change".to_owned(),
        ));
    }
    Ok(op_id)
}

pub(super) fn request_hash<T: Serialize>(
    op: &str,
    slug: &str,
    payload: &T,
) -> Result<String, LibraryError> {
    let encoded = serde_json::to_vec(&(op, slug, payload))
        .map_err(|e| LibraryError::Invalid(e.to_string()))?;
    Ok(hex_sha256(&encoded))
}

pub(super) fn lookup<T: DeserializeOwned>(
    tx: &Transaction<'_>,
    op_id: Uuid,
    principal: Option<&str>,
    req_hash: &str,
) -> Result<Option<T>, LibraryError> {
    let row: Option<(Option<String>, String, String)> = tx
        .query_row(
            "SELECT principal_id, request_sha256, result_json
             FROM host_library_operations
             WHERE operation_id = ?1",
            [op_id.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(HostCatalogError::from)?;
    let Some((stored_principal, stored_hash, result_json)) = row else {
        return Ok(None);
    };
    if stored_principal.as_deref() != principal || stored_hash != req_hash {
        return Err(LibraryError::OperationReused(op_id));
    }
    let decoded: T = serde_json::from_str(&result_json)
        .map_err(|e| HostCatalogError::Invalid(format!("corrupt library receipt: {e}")))?;
    Ok(Some(decoded))
}

pub(super) fn record<T: Serialize>(
    tx: &Transaction<'_>,
    op_id: Uuid,
    principal: Option<&str>,
    req_hash: &str,
    result: &T,
    now_ms: i64,
) -> Result<(), LibraryError> {
    let result_json = serde_json::to_string(result)
        .map_err(|e| HostCatalogError::Invalid(format!("encode library receipt: {e}")))?;
    tx.execute(
        "INSERT INTO host_library_operations(
             operation_id, principal_id, request_sha256, result_json, created_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![op_id.to_string(), principal, req_hash, result_json, now_ms],
    )
    .map_err(HostCatalogError::from)?;
    Ok(())
}
