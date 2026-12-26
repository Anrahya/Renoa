//! Persistent browser identity, independent of any transport connection or Host runtime.

use std::{
    path::Path,
    time::{Duration, SystemTime},
};

use axum::http::{HeaderMap, HeaderValue, header};
use renoa_protocol::{PrincipalId, SurfaceRef};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{
    BrowserPairingToken, ConnectionTicket, ControlError,
    browser_identity::TicketGrant,
    browser_ticket_store::insert_ticket,
    db_pool::ControlDb,
    identity::{BrowserSessionToken, Secret as _},
    identity_store::timestamp_millis,
    store::{id_error, sqlite_error},
};

// A remembered browser renews after half its 180-day lifetime. Neither IP address
// nor a process-local secret participates, so network changes/restarts preserve login.
pub(crate) const SESSION_LIFETIME: Duration = Duration::from_hours(180 * 24);
pub(crate) const COOKIE_NAME: &str = "__Host-renoa_session";
pub(crate) const CLEAR_COOKIE: &str =
    "__Host-renoa_session=; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age=0";

#[derive(Clone)]
pub struct BrowserSessions {
    db: ControlDb,
}

/// An authenticated identity, not authorization to manage any particular Host.
pub struct BrowserSession {
    principal: PrincipalId,
    token: BrowserSessionToken,
    expires_at_ms: i64,
}

impl BrowserSession {
    #[must_use]
    pub const fn principal_id(&self) -> PrincipalId {
        self.principal
    }

    /// Refreshes the browser cookie to the persisted expiry, without exposing it in JSON.
    /// # Errors
    /// Returns an invalid clock or cookie encoding error.
    pub fn cookie(&self, now: SystemTime) -> Result<HeaderValue, ControlError> {
        session_cookie(&self.token, self.expires_at_ms, now)
    }
}

impl BrowserSessions {
    /// Opens existing identity storage. Does not initialize a coordinator or a Host.
    /// # Errors
    /// Returns missing/incompatible identity storage and filesystem failures.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ControlError> {
        let path = std::fs::canonicalize(path).map_err(|error| {
            ControlError::store(format!("identity database unavailable: {error}"))
        })?;
        let db = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(sqlite_error)?;
        db.prepare(
            "SELECT token_hash, principal_id, credential_id, expires_at_ms FROM browser_sessions",
        )
        .map_err(sqlite_error)?;
        Ok(Self {
            db: ControlDb::open_existing(path),
        })
    }

    /// Shares an already-initialized coordinator connection pool on the same DB.
    pub(crate) const fn from_db(db: ControlDb) -> Self {
        Self { db }
    }

    /// Creates a one-use browser pairing grant through trusted local administration.
    /// # Errors
    /// Returns storage, clock, or random-source failures. The database must already exist.
    pub async fn create_pairing(
        &self,
        principal: PrincipalId,
        expires_at: SystemTime,
    ) -> Result<BrowserPairingToken, ControlError> {
        crate::browser_pairing_store::create(&self.db, principal, expires_at).await
    }

    pub(crate) async fn pair(
        &self,
        token: BrowserPairingToken,
        nonce: String,
        now: SystemTime,
    ) -> Result<BrowserSession, ControlError> {
        let session = token
            .session_for(&nonce)
            .ok_or_else(ControlError::authentication_failed)?;
        let (principal, expires_at_ms) =
            crate::browser_pairing_store::redeem(&self.db, token, session.clone(), now).await?;
        Ok(BrowserSession {
            principal,
            token: session,
            expires_at_ms,
        })
    }

    /// Validates and renews a remembered browser against durable identity storage.
    /// Unknown/expired cookies return `None`; storage failures remain errors.
    /// Cancelling may leave a harmless expiry renewal completing in the background.
    /// # Errors
    /// Returns storage or clock failures; these must not be treated as logout.
    pub async fn authenticate(
        &self,
        headers: &HeaderMap,
        now: SystemTime,
    ) -> Result<Option<BrowserSession>, ControlError> {
        let Some(token) = cookie_token(headers) else {
            return Ok(None);
        };
        let Some(hash) = token.digest() else {
            return Ok(None);
        };
        let now_ms = timestamp_millis(now)?;
        let expiry = session_expiry(now)?;
        self.db
            .with_connection(move |db| {
                // Fast path: check validity read-only first so normal HTTP requests
                // take no SQLite write lock; upgrade to IMMEDIATE only when renewal is due.
                let Some((principal, expires_at_ms)) = lookup_active_session(db, &hash, now_ms)?
                else {
                    return Ok(None);
                };
                if !needs_renewal(expires_at_ms, now_ms, expiry) {
                    return Ok(Some(BrowserSession {
                        principal: PrincipalId::from_uuid(principal.parse().map_err(id_error)?),
                        token,
                        expires_at_ms,
                    }));
                }
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(sqlite_error)?;
                // Re-validate inside the write transaction so a concurrent logout,
                // revocation, or passkey removal cannot be resurrected by renewal.
                let Some((principal, mut expires_at_ms)) =
                    lookup_active_session(&tx, &hash, now_ms)?
                else {
                    return Ok(None);
                };
                if needs_renewal(expires_at_ms, now_ms, expiry) {
                    tx.execute(
                        "UPDATE browser_sessions SET expires_at_ms=?2 WHERE token_hash=?1",
                        params![hash.as_slice(), expiry],
                    )
                    .map_err(sqlite_error)?;
                    expires_at_ms = expiry;
                }
                tx.commit().map_err(sqlite_error)?;
                Ok(Some(BrowserSession {
                    principal: PrincipalId::from_uuid(principal.parse().map_err(id_error)?),
                    token,
                    expires_at_ms,
                }))
            })
            .await
    }

    /// Revokes this browser only. Repetition and absent cookies are harmless.
    /// # Errors
    /// Returns a storage failure; a lost response can safely be retried.
    pub async fn logout(&self, headers: &HeaderMap) -> Result<(), ControlError> {
        let Some(hash) = cookie_token(headers).and_then(|token| token.digest()) else {
            return Ok(());
        };
        self.db
            .with_connection(move |db| {
                db.execute(
                    "DELETE FROM browser_sessions WHERE token_hash=?1",
                    [hash.as_slice()],
                )
                .map_err(sqlite_error)?;
                Ok(())
            })
            .await
    }

    /// Revokes an owner's remembered logins and existing pairing codes atomically.
    /// Trusted local administration can issue fresh codes afterward.
    /// # Errors
    /// Returns a storage failure.
    pub async fn revoke(&self, principal: PrincipalId) -> Result<(), ControlError> {
        self.db
            .with_connection(move |db| {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(sqlite_error)?;
                let principal = principal.to_string();
                // Pairing redemption takes the same write transaction: it either
                // precedes this revocation and loses its session, or finds no grant.
                tx.execute(
                    "DELETE FROM browser_sessions WHERE principal_id=?1",
                    [&principal],
                )
                .map_err(sqlite_error)?;
                tx.execute(
                    "DELETE FROM browser_pairings WHERE principal_id=?1",
                    [&principal],
                )
                .map_err(sqlite_error)?;
                tx.commit().map_err(sqlite_error)
            })
            .await
    }

    pub(crate) async fn connection_ticket(
        &self,
        session: &BrowserSession,
        surface: SurfaceRef,
        now: SystemTime,
    ) -> Result<Option<ConnectionTicket>, ControlError> {
        let hash = session
            .token
            .digest()
            .ok_or_else(ControlError::authentication_failed)?;
        let ticket = ConnectionTicket::generate()?;
        let ticket_hash = ticket
            .digest()
            .ok_or_else(ControlError::authentication_failed)?;
        let now_ms = timestamp_millis(now)?;
        let expires = now_ms
            .checked_add(60_000)
            .ok_or_else(|| ControlError::store("ticket expiry overflow"))?;
        self.db
            .with_connection(move |db| {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(sqlite_error)?;
                // Recheck inside issuance transaction so logout cannot race a new admission.
                let Some((principal, _)) = lookup_active_session(&tx, &hash, now_ms)? else {
                    return Ok(None);
                };
                tx.execute(
                    "DELETE FROM browser_connection_tickets WHERE expires_at_ms<=?1",
                    [now_ms],
                )
                .map_err(sqlite_error)?;
                insert_ticket(
                    &tx,
                    &ticket_hash,
                    PrincipalId::from_uuid(principal.parse().map_err(id_error)?),
                    &surface,
                    expires,
                )?;
                tx.commit().map_err(sqlite_error)?;
                Ok(Some(ticket))
            })
            .await
    }

    pub(crate) async fn create_device_pairing(
        &self,
        session: &BrowserSession,
        now: SystemTime,
        expires_at: SystemTime,
    ) -> Result<Option<(crate::DevicePairingToken, i64)>, ControlError> {
        let hash = session
            .token
            .digest()
            .ok_or_else(ControlError::authentication_failed)?;
        let now_ms = timestamp_millis(now)?;
        let expiry_ms = timestamp_millis(expires_at)?;
        self.db
            .with_connection(move |db| {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(sqlite_error)?;
                // Recheck inside issuance transaction so logout cannot race a new pairing grant.
                let Some((principal, _)) = lookup_active_session(&tx, &hash, now_ms)? else {
                    return Ok(None);
                };
                let principal_id = PrincipalId::from_uuid(principal.parse().map_err(id_error)?);
                let token = crate::device_pairings::insert_device_pairing(
                    &tx,
                    principal_id,
                    now_ms,
                    expiry_ms,
                )?;
                tx.commit().map_err(sqlite_error)?;
                Ok(Some((token, expiry_ms)))
            })
            .await
    }
}

fn lookup_active_session(
    db: &Connection,
    hash: &[u8; 32],
    now_ms: i64,
) -> Result<Option<(String, i64)>, ControlError> {
    db.query_row(
        "SELECT s.principal_id, s.expires_at_ms FROM browser_sessions s
         LEFT JOIN passkeys p ON p.credential_id=s.credential_id
         WHERE s.token_hash=?1 AND s.expires_at_ms>?2
         AND (s.credential_id IS NULL OR p.principal_id=s.principal_id)",
        params![hash.as_slice(), now_ms],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(sqlite_error)
}

const fn needs_renewal(expires_at_ms: i64, now_ms: i64, expiry: i64) -> bool {
    expires_at_ms.saturating_sub(now_ms) < expiry.saturating_sub(now_ms) / 2
}

pub(crate) fn insert_session(
    db: &Connection,
    principal: PrincipalId,
    credential: &[u8],
    grant: &TicketGrant,
) -> Result<(), ControlError> {
    let hash = grant
        .session
        .digest()
        .ok_or_else(ControlError::authentication_failed)?;
    let expiry = timestamp_millis(grant.session_expires_at)?;
    db.execute(
        "DELETE FROM browser_sessions WHERE expires_at_ms<=?1",
        [timestamp_millis(SystemTime::now())?],
    )
    .map_err(sqlite_error)?;
    db.execute(
        "INSERT INTO browser_sessions(token_hash,principal_id,credential_id,expires_at_ms) VALUES(?1,?2,?3,?4)",
        params![hash.as_slice(), principal.to_string(), credential, expiry],
    )
    .map_err(sqlite_error)?;
    Ok(())
}

pub(crate) fn session_cookie(
    token: &BrowserSessionToken,
    expiry_ms: i64,
    now: SystemTime,
) -> Result<HeaderValue, ControlError> {
    let max_age = (expiry_ms - timestamp_millis(now)?).max(0) / 1000;
    HeaderValue::from_str(&format!(
        "{COOKIE_NAME}={}; Path=/; Secure; HttpOnly; SameSite=Strict; Max-Age={max_age}",
        token.expose()
    ))
    .map_err(|_| ControlError::store("browser session cookie encoding failed"))
}

fn cookie_token(headers: &HeaderMap) -> Option<BrowserSessionToken> {
    let mut found = None;
    for header in headers.get_all(header::COOKIE) {
        for item in header.to_str().ok()?.split(';') {
            if let Some((name, value)) = item.trim().split_once('=')
                && name == COOKIE_NAME
            {
                if found.is_some() {
                    return None;
                }
                found = Some(BrowserSessionToken::from_encoded(value)?);
            }
        }
    }
    found
}

fn session_expiry(now: SystemTime) -> Result<i64, ControlError> {
    timestamp_millis(
        now.checked_add(SESSION_LIFETIME)
            .ok_or_else(|| ControlError::store("session expiry overflow"))?,
    )
}
