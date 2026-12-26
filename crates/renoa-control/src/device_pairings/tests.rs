//! Store, migration, capacity, expiry, and sole-principal tests for QR device
//! pairing. Real ECDSA proof and HTTP route tests live in `tests/device_pairings.rs`,
//! keeping key material outside `src/`.

use std::time::{Duration, SystemTime};

use renoa_protocol::{PrincipalId, SurfaceRef};
use renoa_rcp_wire::DevicePairingToken;
use tempfile::tempdir;

use super::{DEVICE_PAIRING_LIFETIME, MAX_ACTIVE_DEVICE_PAIRINGS, ProvenDevicePairing};
use crate::{
    control_schema::open_connection,
    coordinator::ControlErrorKind,
    device_key::{DevicePublicKey, DeviceRegistration},
    identity::Secret as _,
    store::ControlStore,
};

fn pairing_with_key(seed: u16, token: &DevicePairingToken, label: &str) -> ProvenDevicePairing {
    let mut point = [0_u8; 65];
    point[0] = 0x04;
    point[1..3].copy_from_slice(&seed.to_be_bytes());
    ProvenDevicePairing {
        token_hash: token.digest().expect("valid token"),
        surface: SurfaceRef::new("android"),
        registration: DeviceRegistration {
            key: DevicePublicKey::from_bytes(&point).expect("key shape"),
            label: label.to_owned(),
        },
    }
}

#[tokio::test]
async fn redeem_creates_device_allows_same_key_retry_and_refuses_second_key_or_revoked() {
    let dir = tempdir().expect("tempdir");
    let store = ControlStore::open(dir.path().join("control.sqlite3")).expect("open store");
    let principal = PrincipalId::new();
    let now = SystemTime::now();
    let (token, _) = store
        .create_device_pairing(principal, now, now + DEVICE_PAIRING_LIFETIME)
        .await
        .expect("create pairing");

    let (paired_principal, first) = store
        .redeem_device_pairing(pairing_with_key(1, &token, "Pixel 9"), now)
        .await
        .expect("first redeem");
    assert_eq!(paired_principal, principal);
    assert!(!first.adopted);

    let (retry_principal, retry) = store
        .redeem_device_pairing(
            pairing_with_key(1, &token, "Pixel 9"),
            now + Duration::from_secs(5),
        )
        .await
        .expect("idempotent retry");
    assert_eq!(retry_principal, principal);
    assert!(retry.adopted);
    assert_eq!(retry.credentials.device_id, first.credentials.device_id);
    assert_ne!(
        retry.credentials.credential.expose(),
        first.credentials.credential.expose()
    );

    let error = store
        .redeem_device_pairing(
            pairing_with_key(2, &token, "Intruder"),
            now + Duration::from_secs(10),
        )
        .await
        .expect_err("second key must be refused");
    assert_eq!(error.kind(), ControlErrorKind::Authentication);

    store
        .revoke_device(first.credentials.device_id)
        .await
        .expect("revoke");
    let error = store
        .redeem_device_pairing(
            pairing_with_key(1, &token, "Pixel 9"),
            now + Duration::from_secs(15),
        )
        .await
        .expect_err("revoked key must not revive");
    assert_eq!(error.kind(), ControlErrorKind::Conflict);
}

#[tokio::test]
async fn expired_token_and_capacity_are_refused() {
    let dir = tempdir().expect("tempdir");
    let store = ControlStore::open(dir.path().join("control.sqlite3")).expect("open store");
    let principal = PrincipalId::new();
    let now = SystemTime::now();
    let (token, _) = store
        .create_device_pairing(principal, now, now + DEVICE_PAIRING_LIFETIME)
        .await
        .expect("create pairing");

    let error = store
        .redeem_device_pairing(
            pairing_with_key(1, &token, "Pixel 9"),
            now + DEVICE_PAIRING_LIFETIME + Duration::from_secs(1),
        )
        .await
        .expect_err("expired pairing must fail");
    assert_eq!(error.kind(), ControlErrorKind::Authentication);

    for _ in 1..MAX_ACTIVE_DEVICE_PAIRINGS {
        store
            .create_device_pairing(principal, now, now + DEVICE_PAIRING_LIFETIME)
            .await
            .expect("within capacity");
    }
    let error = store
        .create_device_pairing(principal, now, now + DEVICE_PAIRING_LIFETIME)
        .await
        .expect_err("exceeds capacity");
    assert_eq!(error.kind(), ControlErrorKind::Capacity);
}

#[tokio::test]
async fn sole_principal_resolves_single_owner_and_refuses_zero_or_multiple() {
    let dir = tempdir().expect("tempdir");
    let store = ControlStore::open(dir.path().join("control.sqlite3")).expect("open store");
    let error = store
        .sole_principal()
        .await
        .expect_err("empty db has no principal");
    assert_eq!(error.kind(), ControlErrorKind::NotFound);

    let first = PrincipalId::new();
    let now = SystemTime::now();
    let (token, _) = store
        .create_device_pairing(first, now, now + DEVICE_PAIRING_LIFETIME)
        .await
        .expect("create");
    store
        .redeem_device_pairing(pairing_with_key(1, &token, "Phone 1"), now)
        .await
        .expect("redeem");
    assert_eq!(store.sole_principal().await.expect("sole principal"), first);

    let second = PrincipalId::new();
    let (token2, _) = store
        .create_device_pairing(second, now, now + DEVICE_PAIRING_LIFETIME)
        .await
        .expect("create second");
    store
        .redeem_device_pairing(pairing_with_key(2, &token2, "Phone 2"), now)
        .await
        .expect("redeem second");
    let error = store
        .sole_principal()
        .await
        .expect_err("multiple principals must be ambiguous");
    assert_eq!(error.kind(), ControlErrorKind::Conflict);
}

#[tokio::test]
async fn sole_principal_counts_browser_sessions_and_bearer_surface_devices() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("control.sqlite3");
    let store = ControlStore::open(&path).expect("open store");
    let first = PrincipalId::new();
    let sessions = crate::BrowserSessions::from_db(store.db.clone());
    let now = SystemTime::now();
    let pairing = sessions
        .create_pairing(first, now + Duration::from_mins(5))
        .await
        .expect("browser pairing");
    sessions
        .pair(pairing, "22".repeat(32), now)
        .await
        .expect("pair browser");
    assert_eq!(
        store.sole_principal().await.expect("browser-only owner"),
        first
    );

    let second = PrincipalId::new();
    let enrollment = store
        .create_enrollment(
            crate::PeerIdentity::Surface {
                principal_id: second,
                surface: SurfaceRef::new("discord"),
            },
            now + Duration::from_mins(5),
        )
        .await
        .expect("enroll surface");
    store
        .claim_enrollment(enrollment)
        .await
        .expect("claim surface");
    let error = store
        .sole_principal()
        .await
        .expect_err("second surface principal must make auto-selection ambiguous");
    assert_eq!(error.kind(), ControlErrorKind::Conflict);
}

#[test]
fn schema_v19_upgrades_cleanly_to_v20_with_device_pairings_table() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("control.sqlite3");
    let store = ControlStore::open(&path).expect("open");
    drop(store);
    let conn = open_connection(&path).expect("open raw");
    conn.execute_batch("DROP TABLE device_pairings; PRAGMA user_version = 19;")
        .expect("simulate v19");
    drop(conn);

    let reopened = ControlStore::open(&path).expect("upgrade v19 to v20");
    drop(reopened);
    let conn = open_connection(&path).expect("inspect upgraded");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    let exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'device_pairings')",
            [],
            |row| row.get(0),
        )
        .expect("table exists");
    assert_eq!(version, 20);
    assert!(exists);
}
