//! Single-use, short-lived device pairing tokens (typically scanned via QR).
//!
//! An owner with local coordinator access (`renoa-coordinator pair-device`) or
//! a signed-in Control Room session mints a 256-bit pairing token. Only its
//! domain-separated SHA-256 digest is stored. An app proves possession of its
//! hardware P-256 device key by signing `renoa device pair v1\n<origin>\n<token>`
//! and redeems the token for the same key-bound device credentials a passkey
//! sign-in produces.
//!
//! Retrying redemption with the same token and same proven public key before
//! expiry converges on the same device (rotating its bearer credential); any
//! other key is rejected once claimed, and revoking the device prevents
//! resurrection.

use std::time::{Duration, SystemTime};

use renoa_protocol::{PrincipalId, SurfaceRef};
use renoa_rcp_wire::device_pair_message;
use rusqlite::{Connection, OptionalExtension as _, TransactionBehavior, params};

use crate::{
    ControlError, DevicePairingToken,
    browser_identity_store::MAX_ACTIVE_CEREMONIES,
    device_key::{DeviceRegistration, DeviceSignature},
    device_store::{SignedInDevice, sign_in_device},
    identity::Secret as _,
    identity_store::timestamp_millis,
    store::{ControlStore, id_error, sqlite_error},
};

/// How long a generated QR pairing code remains valid.
pub const DEVICE_PAIRING_LIFETIME: Duration = Duration::from_mins(5);

/// Maximum unexpired device pairing grants allowed at once.
const MAX_ACTIVE_DEVICE_PAIRINGS: i64 = MAX_ACTIVE_CEREMONIES;

pub(crate) fn create_schema(connection: &Connection) -> Result<(), ControlError> {
    connection
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS device_pairings (
                token_hash BLOB PRIMARY KEY CHECK (length(token_hash) = 32),
                principal_id TEXT NOT NULL,
                expires_at_ms INTEGER NOT NULL,
                claimed_public_key BLOB CHECK (
                    claimed_public_key IS NULL
                    OR (
                        length(claimed_public_key) = 65
                        AND hex(substr(claimed_public_key, 1, 1)) = '04'
                    )
                )
            );",
        )
        .map_err(sqlite_error)
}

/// A pairing redemption whose device key already signed `origin` and `token`.
pub(crate) struct ProvenDevicePairing {
    token_hash: [u8; 32],
    surface: SurfaceRef,
    registration: DeviceRegistration,
}

impl ProvenDevicePairing {
    /// Validates the token format and cryptographic proof before touching SQLite.
    pub(crate) fn verify(
        origin: &str,
        token: &DevicePairingToken,
        surface: SurfaceRef,
        registration: DeviceRegistration,
        proof: &str,
    ) -> Result<Self, ControlError> {
        let message = device_pair_message(origin, token.expose());
        let verified = DeviceSignature::parse(proof)
            .is_some_and(|signature| registration.key.verify(&message, &signature));
        if !verified {
            return Err(ControlError::invalid(
                "deviceProof is not the key's signature over \
                 \"renoa device pair v1\\n<origin>\\n<pairingToken>\"",
            ));
        }
        let token_hash = token
            .digest()
            .ok_or_else(ControlError::authentication_failed)?;
        Ok(Self {
            token_hash,
            surface,
            registration,
        })
    }
}

/// Inserts a fresh single-use device pairing grant inside an active write
/// transaction, pruning expired grants and enforcing the active-grant bound.
pub(crate) fn insert_device_pairing(
    transaction: &Connection,
    principal_id: PrincipalId,
    now_ms: i64,
    expiry_ms: i64,
) -> Result<DevicePairingToken, ControlError> {
    if expiry_ms <= now_ms {
        return Err(ControlError::invalid(
            "device pairing expiry must be in the future",
        ));
    }
    let token = DevicePairingToken::generate()?;
    let token_hash = token
        .digest()
        .ok_or_else(|| ControlError::store("generated an invalid device pairing token"))?;
    transaction
        .execute(
            "DELETE FROM device_pairings WHERE expires_at_ms <= ?1",
            [now_ms],
        )
        .map_err(sqlite_error)?;
    let active: i64 = transaction
        .query_row("SELECT COUNT(*) FROM device_pairings", [], |row| row.get(0))
        .map_err(sqlite_error)?;
    if active >= MAX_ACTIVE_DEVICE_PAIRINGS {
        return Err(ControlError::capacity(
            "too many active device pairings; wait a moment and try again",
        ));
    }
    transaction
        .execute(
            "INSERT INTO device_pairings (token_hash, principal_id, expires_at_ms)
             VALUES (?1, ?2, ?3)",
            params![token_hash.as_slice(), principal_id.to_string(), expiry_ms],
        )
        .map_err(sqlite_error)?;
    Ok(token)
}

impl ControlStore {
    pub(crate) async fn create_device_pairing(
        &self,
        principal_id: PrincipalId,
        now: SystemTime,
        expires_at: SystemTime,
    ) -> Result<(DevicePairingToken, i64), ControlError> {
        let now_ms = timestamp_millis(now)?;
        let expiry_ms = timestamp_millis(expires_at)?;
        self.with_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            let token = insert_device_pairing(&transaction, principal_id, now_ms, expiry_ms)?;
            transaction.commit().map_err(sqlite_error)?;
            Ok((token, expiry_ms))
        })
        .await
    }

    pub(crate) async fn redeem_device_pairing(
        &self,
        pairing: ProvenDevicePairing,
        now: SystemTime,
    ) -> Result<(PrincipalId, SignedInDevice), ControlError> {
        let now_ms = timestamp_millis(now)?;
        self.with_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            transaction
                .execute(
                    "DELETE FROM device_pairings WHERE expires_at_ms <= ?1",
                    [now_ms],
                )
                .map_err(sqlite_error)?;
            let grant: Option<(String, Option<Vec<u8>>)> = transaction
                .query_row(
                    "SELECT principal_id, claimed_public_key
                     FROM device_pairings
                     WHERE token_hash = ?1 AND expires_at_ms > ?2",
                    params![pairing.token_hash.as_slice(), now_ms],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(sqlite_error)?;
            let (raw_principal, claimed_key) =
                grant.ok_or_else(ControlError::authentication_failed)?;
            let principal_id = PrincipalId::from_uuid(raw_principal.parse().map_err(id_error)?);
            let public_key = pairing.registration.key.as_bytes().as_slice();
            if let Some(claimed) = claimed_key.as_deref()
                && claimed != public_key
            {
                return Err(ControlError::authentication_failed());
            }
            let signed_in = sign_in_device(
                &transaction,
                principal_id,
                &pairing.surface,
                &pairing.registration,
                now_ms,
            )?;
            if claimed_key.is_none() {
                transaction
                    .execute(
                        "UPDATE device_pairings
                         SET claimed_public_key = ?2
                         WHERE token_hash = ?1",
                        params![pairing.token_hash.as_slice(), public_key],
                    )
                    .map_err(sqlite_error)?;
            }
            transaction.commit().map_err(sqlite_error)?;
            Ok((principal_id, signed_in))
        })
        .await
    }

    /// Returns the sole principal known to this coordinator, or an error when
    /// none or more than one exist.
    pub(crate) async fn sole_principal(&self) -> Result<PrincipalId, ControlError> {
        self.with_connection(|connection| {
            let mut statement = connection
                .prepare(
                    "SELECT principal_id FROM (
                         SELECT principal_id FROM node_owners
                         UNION SELECT principal_id FROM passkeys
                         UNION SELECT principal_id FROM device_keys
                         UNION SELECT principal_id FROM browser_sessions
                         UNION SELECT principal_id FROM tasks
                         UNION SELECT json_extract(peer_json, '$.principal_id') AS principal_id
                             FROM devices
                             WHERE json_extract(peer_json, '$.role') = 'surface'
                               AND json_extract(peer_json, '$.principal_id') IS NOT NULL
                     )
                     LIMIT 2",
                )
                .map_err(sqlite_error)?;
            let rows = statement
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(sqlite_error)?;
            let found = rows.collect::<Result<Vec<_>, _>>().map_err(sqlite_error)?;
            match found.as_slice() {
                [only] => Ok(PrincipalId::from_uuid(only.parse().map_err(id_error)?)),
                [] => Err(ControlError::not_found(
                    "no principal found in coordinator database; pass <principal-id> explicitly",
                )),
                _ => Err(ControlError::conflict(
                    "multiple principals exist in coordinator database; pass <principal-id> explicitly",
                )),
            }
        })
        .await
    }
}

#[cfg(test)]
mod tests;
