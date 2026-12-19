use std::time::SystemTime;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{
    ControlError, DeviceCredential, DeviceCredentials, DeviceId, EnrollmentToken, NodeId,
    PeerIdentity,
    command_stop::{PendingStop, load_pending_stops_in},
    device_key::DevicePublicKey,
    dispatch_store::{PendingExecution, load_pending_executions_in},
    identity::Secret as _,
    store::{ControlStore, json_error, sqlite_error},
};

/// A device whose bearer credential checked out. When it registered a key, the
/// connection must still prove it holds that key before it is authenticated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuthenticatedDevice {
    pub(crate) device_id: DeviceId,
    pub(crate) peer: PeerIdentity,
    pub(crate) key: Option<DevicePublicKey>,
    /// The digest of the credential that was presented. Activating the
    /// connection checks it is still the device's credential, so a sign-in
    /// that replaced it in between ends this connection too.
    pub(crate) credential_hash: [u8; 32],
}

impl ControlStore {
    pub(crate) async fn create_enrollment(
        &self,
        peer: PeerIdentity,
        expires_at: SystemTime,
    ) -> Result<EnrollmentToken, ControlError> {
        let (token, enrollment) = PendingEnrollment::new(&peer, expires_at)?;
        self.with_connection(move |connection| enrollment.insert(connection))
            .await?;
        Ok(token)
    }

    pub(crate) async fn claim_enrollment(
        &self,
        token: EnrollmentToken,
    ) -> Result<DeviceCredentials, ControlError> {
        let token_hash = token
            .digest()
            .ok_or_else(ControlError::authentication_failed)?;
        let credential = DeviceCredential::generate()?;
        let credential_hash = credential
            .digest()
            .ok_or_else(|| ControlError::store("generated an invalid device credential"))?;
        let device_id = DeviceId::new();
        let now_ms = timestamp_millis(SystemTime::now())?;
        self.with_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            let peer_json = transaction
                .query_row(
                    "SELECT peer_json FROM enrollments
                     WHERE token_hash = ?1 AND expires_at_ms > ?2",
                    params![token_hash.as_slice(), now_ms],
                    |row| row.get::<_, String>(0),
                )
                .optional()
                .map_err(sqlite_error)?
                .ok_or_else(ControlError::authentication_failed)?;
            let deleted = transaction
                .execute(
                    "DELETE FROM enrollments WHERE token_hash = ?1",
                    [token_hash.as_slice()],
                )
                .map_err(sqlite_error)?;
            if deleted != 1 {
                return Err(ControlError::authentication_failed());
            }
            transaction
                .execute(
                    "INSERT INTO devices (device_id, credential_hash, peer_json)
                     VALUES (?1, ?2, ?3)",
                    params![device_id.to_string(), credential_hash.as_slice(), peer_json,],
                )
                .map_err(sqlite_error)?;
            transaction.commit().map_err(sqlite_error)?;
            Ok(())
        })
        .await?;
        Ok(DeviceCredentials {
            device_id,
            credential,
        })
    }

    pub(crate) async fn authenticate_device(
        &self,
        credentials: DeviceCredentials,
    ) -> Result<AuthenticatedDevice, ControlError> {
        let credential_hash = credentials
            .credential
            .digest()
            .ok_or_else(ControlError::authentication_failed)?;
        let device_id = credentials.device_id;
        self.with_connection(move |connection| {
            let (peer_json, public_key) = connection
                .query_row(
                    "SELECT d.peer_json, k.public_key
                     FROM devices d LEFT JOIN device_keys k ON k.device_id = d.device_id
                     WHERE d.device_id = ?1 AND d.credential_hash = ?2 AND d.revoked = 0",
                    params![device_id.to_string(), credential_hash.as_slice()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<Vec<u8>>>(1)?)),
                )
                .optional()
                .map_err(sqlite_error)?
                .ok_or_else(ControlError::authentication_failed)?;
            let key = public_key
                .map(|bytes| {
                    DevicePublicKey::from_bytes(&bytes)
                        .ok_or_else(|| ControlError::store("a stored device key is invalid"))
                })
                .transpose()?;
            Ok(AuthenticatedDevice {
                device_id,
                peer: serde_json::from_str(&peer_json).map_err(json_error)?,
                key,
                credential_hash,
            })
        })
        .await
    }

    pub(crate) async fn revoke_device(&self, device_id: DeviceId) -> Result<(), ControlError> {
        self.with_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite_error)?;
            if !mark_revoked(&transaction, device_id)? {
                return Err(ControlError::not_found(format!(
                    "device {device_id} was not found"
                )));
            }
            transaction.commit().map_err(sqlite_error)
        })
        .await
    }

    /// Atomically verifies device credentials and (for a node) loads its pending
    /// executions and pending stops from one SQLite read snapshot.
    pub(crate) async fn load_activation_snapshot(
        &self,
        device_id: DeviceId,
        credential_hash: [u8; 32],
        node_id: Option<NodeId>,
    ) -> Result<Option<(Vec<PendingExecution>, Vec<PendingStop>)>, ControlError> {
        self.with_connection(move |connection| {
            let transaction = connection
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sqlite_error)?;
            if !device_accepts_in(&transaction, device_id, credential_hash)? {
                return Ok(None);
            }
            let snapshot = match node_id {
                Some(node_id) => (
                    load_pending_executions_in(&transaction, node_id)?,
                    load_pending_stops_in(&transaction, node_id)?,
                ),
                None => (Vec::new(), Vec::new()),
            };
            Ok(Some(snapshot))
        })
        .await
    }

    /// Whether the device is not revoked and still holds the credential with
    /// this digest.
    #[cfg(test)]
    pub(crate) async fn device_accepts(
        &self,
        device_id: DeviceId,
        credential_hash: [u8; 32],
    ) -> Result<bool, ControlError> {
        self.with_connection(move |connection| {
            device_accepts_in(connection, device_id, credential_hash)
        })
        .await
    }
}

pub(crate) fn device_accepts_in(
    connection: &Connection,
    device_id: DeviceId,
    credential_hash: [u8; 32],
) -> Result<bool, ControlError> {
    connection
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM devices
                WHERE device_id = ?1 AND credential_hash = ?2 AND revoked = 0
             )",
            params![device_id.to_string(), credential_hash.as_slice()],
            |row| row.get::<_, bool>(0),
        )
        .map_err(sqlite_error)
}

/// What revoking a device writes, for every path that revokes one: the device
/// is marked revoked and its push token is deleted, in the caller's
/// transaction. Returns whether the device exists.
pub(crate) fn mark_revoked(
    connection: &rusqlite::Connection,
    device_id: DeviceId,
) -> Result<bool, ControlError> {
    let changed = connection
        .execute(
            "UPDATE devices SET revoked = 1 WHERE device_id = ?1",
            [device_id.to_string()],
        )
        .map_err(sqlite_error)?;
    crate::push_tokens::forget_device_token(connection, device_id)?;
    crate::setup_notices::forget_device(connection, device_id)?;
    crate::device_requests::forget_approver(connection, device_id)?;
    Ok(changed > 0)
}

/// One single-use enrollment prepared outside the database transaction that
/// stores it.
pub(crate) struct PendingEnrollment {
    token_hash: [u8; 32],
    peer_json: String,
    expires_at_ms: i64,
}

impl PendingEnrollment {
    pub(crate) fn new(
        peer: &PeerIdentity,
        expires_at: SystemTime,
    ) -> Result<(EnrollmentToken, Self), ControlError> {
        let token = EnrollmentToken::generate()?;
        let token_hash = token
            .digest()
            .ok_or_else(|| ControlError::store("generated an invalid enrollment token"))?;
        Ok((
            token,
            Self {
                token_hash,
                peer_json: serde_json::to_string(peer).map_err(json_error)?,
                expires_at_ms: timestamp_millis(expires_at)?,
            },
        ))
    }

    pub(crate) fn insert(&self, connection: &rusqlite::Connection) -> Result<(), ControlError> {
        connection
            .execute(
                "INSERT INTO enrollments (token_hash, peer_json, expires_at_ms)
                 VALUES (?1, ?2, ?3)",
                params![
                    self.token_hash.as_slice(),
                    self.peer_json,
                    self.expires_at_ms
                ],
            )
            .map_err(sqlite_error)?;
        Ok(())
    }
}

pub(crate) fn timestamp_millis(time: SystemTime) -> Result<i64, ControlError> {
    let millis = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(|_| ControlError::invalid("time is before the Unix epoch"))?
        .as_millis();
    i64::try_from(millis).map_err(|_| ControlError::invalid("time exceeds SQLite i64 range"))
}
