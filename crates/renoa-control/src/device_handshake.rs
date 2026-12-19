//! Pre-authentication WebSocket peer handshake: enrolling a device, validating
//! a bearer credential or browser ticket, and challenging a key-bound device
//! for a fresh possession signature. A bearer credential alone never reaches an
//! operation for a key-bound device.

use axum::extract::ws::WebSocket;
use futures_util::stream::SplitStream;

use crate::{
    ClientMessage, DeviceId, EnrollmentToken, ErrorCode, JSON_WS_VERSION, PeerIdentity,
    ServerMessage, control_log,
    coordinator::CoordinatorState,
    device_admin::Authority,
    device_key::{DevicePublicKey, DeviceSignature},
    identity::random_nonce,
    session_registry::DeviceLogin,
    wire::{Outgoing, next_application_message, send_control_error, send_error},
};

pub(crate) struct AuthenticatedPeer {
    pub(crate) authority: Authority,
    pub(crate) peer: PeerIdentity,
    /// Set for a device login: what activation re-checks under the lifecycle lock.
    pub(crate) device: Option<DeviceLogin>,
}

#[expect(
    clippy::too_many_lines,
    reason = "one exhaustive table refuses every operation sent before authentication"
)]
pub(crate) async fn read_peer(
    state: &CoordinatorState,
    receiver: &mut SplitStream<WebSocket>,
    outgoing: &Outgoing,
) -> Option<AuthenticatedPeer> {
    let message = next_application_message(receiver, outgoing).await?;
    let authenticated = match message {
        ClientMessage::Enroll { version, token } => {
            enroll(state, outgoing, version, token).await;
            return None;
        }
        ClientMessage::Authenticate {
            version,
            credentials,
        } => {
            if !check_version(outgoing, version).await {
                return None;
            }
            match state.store.authenticate_device(credentials).await {
                Ok(device) => {
                    let authority = if let Some(key) = &device.key {
                        if !prove_possession(receiver, outgoing, device.device_id, key).await {
                            return None;
                        }
                        Authority::KeyedDevice(device.device_id)
                    } else {
                        Authority::BearerDevice(device.device_id)
                    };
                    AuthenticatedPeer {
                        authority,
                        peer: device.peer,
                        device: Some(DeviceLogin {
                            device_id: device.device_id,
                            credential_hash: device.credential_hash,
                        }),
                    }
                }
                Err(error) => {
                    send_control_error(outgoing, None, &error).await;
                    return None;
                }
            }
        }
        ClientMessage::AuthenticateTicket { version, ticket } => {
            if !check_version(outgoing, version).await {
                return None;
            }
            match state
                .store
                .claim_connection_ticket(ticket, std::time::SystemTime::now())
                .await
            {
                Ok(peer) => AuthenticatedPeer {
                    authority: Authority::Ticket,
                    peer,
                    device: None,
                },
                Err(error) => {
                    send_control_error(outgoing, None, &error).await;
                    return None;
                }
            }
        }
        ClientMessage::DeviceProof { .. }
        | ClientMessage::ListTasks { .. }
        | ClientMessage::ListTargets { .. }
        | ClientMessage::ListDevices { .. }
        | ClientMessage::RevokeDevice { .. }
        | ClientMessage::OpenTask { .. }
        | ClientMessage::AdvertiseTargets { .. }
        | ClientMessage::Attach { .. }
        | ClientMessage::Submit { .. }
        | ClientMessage::StopCommand { .. }
        | ClientMessage::DeleteTask { .. }
        | ClientMessage::CallHost { .. }
        | ClientMessage::ShareLink { .. }
        | ClientMessage::ApproveDevice { .. }
        | ClientMessage::SetPushToken { .. }
        | ClientMessage::ClearPushToken { .. }
        | ClientMessage::AcknowledgeExecution { .. }
        | ClientMessage::AcknowledgeStop { .. }
        | ClientMessage::PublishLiveActivity { .. }
        | ClientMessage::PublishExecutionEvents { .. }
        | ClientMessage::ServeHostControl
        | ClientMessage::CompleteHostCall { .. }
        | ClientMessage::SendAgentMessage { .. }
        | ClientMessage::RequestWake { .. }
        | ClientMessage::SetNoticeKey { .. }
        | ClientMessage::ListNotices { .. }
        | ClientMessage::AcknowledgeNotice { .. }
        | ClientMessage::ListNoticeKeys { .. }
        | ClientMessage::PutNotice { .. }
        | ClientMessage::WithdrawNotices { .. } => {
            send_error(
                outgoing,
                None,
                ErrorCode::InvalidMessage,
                "the first message must establish identity",
            )
            .await;
            return None;
        }
    };
    Some(authenticated)
}

/// Answers an enrollment. The connection ends either way: an enrolled device
/// connects again with its credentials.
async fn enroll(
    state: &CoordinatorState,
    outgoing: &Outgoing,
    version: u32,
    token: EnrollmentToken,
) {
    if !check_version(outgoing, version).await {
        return;
    }
    match state.store.claim_enrollment(token).await {
        Ok(credentials) => {
            let _ = outgoing
                .send(ServerMessage::Enrolled {
                    version: JSON_WS_VERSION,
                    credentials,
                })
                .await;
        }
        Err(error) => send_control_error(outgoing, None, &error).await,
    }
}

async fn check_version(outgoing: &Outgoing, version: u32) -> bool {
    if version != JSON_WS_VERSION {
        send_error(
            outgoing,
            None,
            ErrorCode::VersionMismatch,
            format!("unsupported protocol version {version}"),
        )
        .await;
        return false;
    }
    true
}

/// Challenges the connection of `device_id` and waits for its proof. Returns
/// whether the connection proved it holds `key`; on `false` it has already
/// been answered and must be closed.
async fn prove_possession(
    receiver: &mut SplitStream<WebSocket>,
    outgoing: &Outgoing,
    device_id: DeviceId,
    key: &DevicePublicKey,
) -> bool {
    // The nonce lives only in this connection: a proof made for another
    // connection, or recorded earlier, signs a different message.
    let nonce = match random_nonce() {
        Ok(nonce) => nonce,
        Err(error) => {
            send_control_error(outgoing, None, &error).await;
            return false;
        }
    };
    let challenge = ServerMessage::DeviceChallenge {
        nonce: nonce.clone(),
    };
    if outgoing.send(challenge).await.is_err() {
        return false;
    }
    let Some(message) = next_application_message(receiver, outgoing).await else {
        return false;
    };
    let verified = match message {
        ClientMessage::DeviceProof { signature } => {
            DeviceSignature::parse(&signature).is_some_and(|signature| {
                key.verify(
                    &renoa_rcp_wire::device_proof_message(device_id, &nonce),
                    &signature,
                )
            })
        }
        _ => false,
    };
    if !verified {
        control_log::event(
            "warn",
            "device_proof_rejected",
            &serde_json::json!({ "device_id": device_id }),
        );
        send_error(
            outgoing,
            None,
            ErrorCode::AuthenticationFailed,
            "authentication failed",
        )
        .await;
    }
    verified
}
