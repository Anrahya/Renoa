//! HTTP routes for QR device pairing:
//! - `POST /v1/identity/device-pairings` (browser-session authenticated): mints
//!   a short-lived pairing URI and QR matrix for the signed-in principal.
//! - `POST /v1/identity/pair-device` (unauthenticated, proof-of-possession):
//!   redeems a pairing token with a hardware device key for key-bound credentials.

use std::{sync::Arc, time::SystemTime};

use axum::{
    Router,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderMap, StatusCode, header},
    response::Response,
    routing::post,
};
use renoa_rcp_wire::{
    ApprovedCredentials, DEVICE_PAIR_PATH, DEVICE_PAIRINGS_PATH, PairDeviceRequest,
};
use serde::Serialize;

use crate::{
    ControlError,
    browser_identity::parse_surface,
    browser_identity_http::{
        MAX_IDENTITY_BODY_BYTES, error_response, json_request, same_origin, secure_json,
    },
    coordinator::CoordinatorState,
    device_key::DeviceRegistration,
    device_pairing_qr::{QrMatrix, pairing_uri},
    device_pairings::{DEVICE_PAIRING_LIFETIME, ProvenDevicePairing},
};

pub(crate) fn routes() -> Router<Arc<CoordinatorState>> {
    Router::new()
        .route(
            DEVICE_PAIRINGS_PATH,
            post(create).layer(DefaultBodyLimit::max(4096)),
        )
        .route(
            DEVICE_PAIR_PATH,
            post(redeem).layer(DefaultBodyLimit::max(MAX_IDENTITY_BODY_BYTES)),
        )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DevicePairingCreated {
    uri: String,
    expires_at_ms: i64,
    qr: QrMatrix,
}

async fn create(State(state): State<Arc<CoordinatorState>>, headers: HeaderMap) -> Response {
    let Some(identity) = &state.browser_identity else {
        return error_response(&ControlError::not_found(
            "identity endpoint is not available",
        ));
    };
    if !same_origin(&state, &headers) {
        return error_response(&ControlError::authentication_failed());
    }
    let now = SystemTime::now();
    let session = match state.browser_sessions.authenticate(&headers, now).await {
        Ok(Some(session)) => session,
        Ok(None) => return error_response(&ControlError::authentication_failed()),
        Err(error) => return error_response(&error),
    };
    let Some(expires_at) = now.checked_add(DEVICE_PAIRING_LIFETIME) else {
        return error_response(&ControlError::store("device pairing expiry overflow"));
    };
    let (token, expires_at_ms) = match state
        .browser_sessions
        .create_device_pairing(&session, now, expires_at)
        .await
    {
        Ok(Some(created)) => created,
        Ok(None) => return error_response(&ControlError::authentication_failed()),
        Err(error) => return error_response(&error),
    };
    let uri = match pairing_uri(identity.origin(), &token) {
        Ok(uri) => uri,
        Err(error) => return error_response(&error),
    };
    let qr = match QrMatrix::encode(&uri) {
        Ok(qr) => qr,
        Err(error) => return error_response(&error),
    };
    let mut response = secure_json(
        StatusCode::OK,
        &DevicePairingCreated {
            uri,
            expires_at_ms,
            qr,
        },
    );
    match session.cookie(now) {
        Ok(cookie) => {
            response.headers_mut().insert(header::SET_COOKIE, cookie);
            response
        }
        Err(error) => error_response(&error),
    }
}

async fn redeem(State(state): State<Arc<CoordinatorState>>, request: Request) -> Response {
    let body = match json_request::<PairDeviceRequest>(request, &state).await {
        Ok(body) => body,
        Err(response) => return *response,
    };
    let Some(identity) = &state.browser_identity else {
        return error_response(&ControlError::not_found(
            "identity endpoint is not available",
        ));
    };
    let proven = parse_surface(body.surface).and_then(|surface| {
        let registration = DeviceRegistration::parse(&body.device.public_key, &body.device.label)?;
        ProvenDevicePairing::verify(
            identity.origin(),
            &body.pairing_token,
            surface,
            registration,
            body.device_proof.expose(),
        )
    });
    let pairing = match proven {
        Ok(pairing) => pairing,
        Err(error) => return error_response(&error),
    };
    match state
        .store
        .redeem_device_pairing(pairing, SystemTime::now())
        .await
    {
        Ok((principal_id, signed_in)) => {
            crate::browser_identity::log_device_sign_in(principal_id, &signed_in);
            if signed_in.adopted {
                crate::device_admin::end_device_sessions(&state, signed_in.credentials.device_id)
                    .await;
            }
            secure_json(
                StatusCode::OK,
                &ApprovedCredentials {
                    credentials: signed_in.credentials,
                },
            )
        }
        Err(error) => error_response(&error),
    }
}
