//! Which authenticated connections are live: activating a device or browser
//! peer after it authenticates, and forgetting it when it ends.

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    DeviceId, ErrorCode, JSON_WS_VERSION, PeerIdentity, ServerMessage,
    coordinator::{CoordinatorState, NodeConnection},
    wire::{Outgoing, send_control_error, send_error},
};

pub(crate) async fn activate_ticket_peer(peer: &PeerIdentity, outgoing: &Outgoing) -> bool {
    if !matches!(peer, PeerIdentity::Surface { .. }) {
        return false;
    }
    outgoing
        .send(ServerMessage::Authenticated {
            version: JSON_WS_VERSION,
        })
        .await
        .is_ok()
}

/// A device that authenticated, and the credential it did so with.
pub(crate) struct DeviceLogin {
    pub(crate) device_id: DeviceId,
    pub(crate) credential_hash: [u8; 32],
}

/// Registers the connection of a device that authenticated. Under the
/// lifecycle lock it checks that the device is not revoked and that the
/// credential it connected with is still the device's: a revocation or a
/// repeat sign-in that committed while the connection was proving its key
/// would otherwise end only the sessions registered by then.
///
/// Initial activation frames (`Authenticated`, pending executions, and pending
/// stops) are queued atomically as one non-blocking `OutboundFrame::Batch`
/// before inserting the node into `state.nodes`, so `connection_lifecycle` is
/// never held across socket backpressure while preserving strict frame order.
pub(crate) async fn activate_device(
    state: &CoordinatorState,
    login: &DeviceLogin,
    peer: &PeerIdentity,
    connection_id: Uuid,
    outgoing: &Outgoing,
    cancelled: &CancellationToken,
) -> bool {
    let device_id = login.device_id;
    let node_id = match *peer {
        PeerIdentity::Node { node_id } => Some(node_id),
        PeerIdentity::Surface { .. } => None,
    };
    let lifecycle = state.connection_lifecycle.lock().await;
    let snapshot = state
        .store
        .load_activation_snapshot(device_id, login.credential_hash, node_id)
        .await;
    let (pending, pending_stops) = match snapshot {
        Ok(Some(snapshot)) => snapshot,
        Ok(None) => {
            drop(lifecycle);
            send_error(
                outgoing,
                None,
                ErrorCode::AuthenticationFailed,
                "authentication failed",
            )
            .await;
            return false;
        }
        Err(error) => {
            drop(lifecycle);
            send_control_error(outgoing, None, &error).await;
            return false;
        }
    };
    let mut initial = Vec::with_capacity(1 + pending.len() + pending_stops.len());
    initial.push(ServerMessage::Authenticated {
        version: JSON_WS_VERSION,
    });
    for execution in pending {
        initial.push(ServerMessage::Execute {
            task_id: execution.task_id,
            command: execution.command,
        });
    }
    // After the executions, so the node has admitted a command before it is
    // told to stop it.
    for stop in pending_stops {
        initial.push(ServerMessage::Stop {
            task_id: stop.task_id,
            command_id: stop.command_id,
        });
    }
    if outgoing.try_send_batch(initial).is_err() {
        drop(lifecycle);
        return false;
    }
    register_session(state, device_id, connection_id, cancelled.clone()).await;
    if let Some(node_id) = node_id {
        state.nodes.lock().await.insert(
            node_id,
            NodeConnection {
                connection_id,
                device_id,
                outgoing: outgoing.clone(),
                targets: Vec::new(),
                host_control: false,
            },
        );
    }
    drop(lifecycle);
    true
}

async fn register_session(
    state: &CoordinatorState,
    device_id: DeviceId,
    connection_id: Uuid,
    cancelled: CancellationToken,
) {
    state
        .sessions
        .lock()
        .await
        .entry(device_id)
        .or_default()
        .insert(connection_id, cancelled);
}

pub(crate) async fn cleanup_session(
    state: &CoordinatorState,
    device_id: DeviceId,
    connection_id: Uuid,
) {
    let mut sessions = state.sessions.lock().await;
    let Some(device_sessions) = sessions.get_mut(&device_id) else {
        return;
    };
    device_sessions.remove(&connection_id);
    if device_sessions.is_empty() {
        sessions.remove(&device_id);
    }
}
