use std::{sync::Arc, time::Duration};

use axum::{
    extract::{State, WebSocketUpgrade, ws::Message},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use futures_util::{SinkExt, StreamExt};
use tokio::{
    sync::mpsc,
    time::{Instant, MissedTickBehavior, interval_at, timeout},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    ErrorCode, MAX_APPLICATION_MESSAGE_BYTES, PeerIdentity, ServerMessage, control_log,
    coordinator::CoordinatorState,
    device_admin::{Authority, SurfaceSession},
    device_handshake::{AuthenticatedPeer, read_peer},
    json_ws::JsonOperation,
    node_messages::handle_node_operation,
    session_registry::{activate_device, activate_ticket_peer, cleanup_session},
    surface_operations::handle_surface_operation,
    wire::{
        InboundMessage, OutboundFrame, Outgoing, classify_message, cleanup_connection, send_error,
    },
};

const OUTBOUND_CAPACITY: usize = 128;
/// How long a cancelled connection may spend sending what was already queued.
const CLOSE_FLUSH_DEADLINE: Duration = Duration::from_secs(2);
const WRITER_SHUTDOWN_GRACE: Duration = Duration::from_secs(3);
const WRITE_DEADLINE: Duration = Duration::from_secs(30);
const AUTHENTICATION_DEADLINE: Duration = Duration::from_secs(10);
const TRANSPORT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
/// Maximum silence from an authenticated peer before the coordinator closes
/// the connection (3x `TRANSPORT_KEEPALIVE_INTERVAL`). Any inbound frame,
/// including a `Pong` to the coordinator's keepalive `Ping`, resets this
/// deadline.
const TRANSPORT_LIVENESS_TIMEOUT: Duration = Duration::from_secs(90);

pub(crate) async fn upgrade_connection(
    State(state): State<Arc<CoordinatorState>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let Ok(slot) = Arc::clone(&state.connection_slots).try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    upgrade
        .max_message_size(MAX_APPLICATION_MESSAGE_BYTES)
        .max_frame_size(MAX_APPLICATION_MESSAGE_BYTES)
        .on_upgrade(move |socket| async move {
            serve_connection(state, socket).await;
            drop(slot);
        })
}

async fn serve_connection(state: Arc<CoordinatorState>, socket: axum::extract::ws::WebSocket) {
    let connection_id = Uuid::new_v4();
    let (wire_sender, mut wire_receiver) = socket.split();
    let (outgoing, outbound) = Outgoing::channel(OUTBOUND_CAPACITY);
    let connection_cancelled = CancellationToken::new();
    let writer = spawn_writer(wire_sender, outbound, connection_cancelled.clone());
    let Ok(Some(authenticated)) = timeout(
        AUTHENTICATION_DEADLINE,
        read_peer(&state, &mut wire_receiver, &outgoing),
    )
    .await
    else {
        drop(outgoing);
        await_writer_bounded(writer).await;
        connection_cancelled.cancel();
        return;
    };
    let AuthenticatedPeer {
        authority,
        peer,
        device,
    } = authenticated;
    let activated = match &device {
        Some(login) => {
            activate_device(
                &state,
                login,
                &peer,
                connection_id,
                &outgoing,
                &connection_cancelled,
            )
            .await
        }
        None => activate_ticket_peer(&peer, &outgoing).await,
    };
    if !activated {
        connection_cancelled.cancel();
        drop(outgoing);
        await_writer_bounded(writer).await;
        return;
    }
    serve_messages(
        Arc::clone(&state),
        &mut wire_receiver,
        &outgoing,
        &connection_cancelled,
        &peer,
        authority,
        connection_id,
    )
    .await;

    cleanup_connection(&state, &peer, connection_id).await;
    if let Some(login) = &device {
        cleanup_session(&state, login.device_id, connection_id).await;
    }
    connection_cancelled.cancel();
    drop(outgoing);
    await_writer_bounded(writer).await;
}

/// Bounds waiting on the writer task so a half-open dead peer with a full TCP
/// send buffer cannot hold a connection slot past shutdown grace.
async fn await_writer_bounded(mut writer: tokio::task::JoinHandle<()>) {
    if timeout(WRITER_SHUTDOWN_GRACE, &mut writer).await.is_err() {
        writer.abort();
        let _ = writer.await;
    }
}

struct MessageContext<'a> {
    peer: &'a PeerIdentity,
    authority: Authority,
    connection_id: Uuid,
    host_calls: Arc<tokio::sync::Semaphore>,
}

async fn serve_messages(
    state: Arc<CoordinatorState>,
    receiver: &mut futures_util::stream::SplitStream<axum::extract::ws::WebSocket>,
    outgoing: &Outgoing,
    cancelled: &CancellationToken,
    peer: &PeerIdentity,
    authority: Authority,
    connection_id: Uuid,
) {
    let context = MessageContext {
        peer,
        authority,
        connection_id,
        host_calls: crate::host_control_rcp::call_slots(),
    };
    let liveness = tokio::time::sleep(TRANSPORT_LIVENESS_TIMEOUT);
    tokio::pin!(liveness);
    loop {
        // A cancelled connection, as of a revoked device, takes no further message.
        // Poll `receiver.next()` before `&mut liveness` so an already-buffered
        // inbound frame or `Pong` refreshes liveness instead of firing a false timeout.
        let message = tokio::select! {
            biased;
            () = cancelled.cancelled() => break,
            message = receiver.next() => message,
            () = &mut liveness => {
                control_log::event(
                    "warn",
                    "peer_liveness_timeout",
                    &serde_json::json!({
                        "connection_id": context.connection_id,
                        "role": match context.peer {
                            PeerIdentity::Node { .. } => "node",
                            PeerIdentity::Surface { .. } => "surface",
                        },
                        "timeout_ms": u64::try_from(TRANSPORT_LIVENESS_TIMEOUT.as_millis())
                            .unwrap_or(u64::MAX),
                    }),
                );
                break;
            }
        };
        let message = match message {
            Some(Ok(frame)) => {
                liveness
                    .as_mut()
                    .reset(Instant::now() + TRANSPORT_LIVENESS_TIMEOUT);
                match classify_message(frame) {
                    InboundMessage::Application(message) => message,
                    InboundMessage::Ping => {
                        let _ = outgoing.try_send_flush();
                        continue;
                    }
                    InboundMessage::Pong => continue,
                    InboundMessage::Closed => break,
                    InboundMessage::Invalid(request_id) => {
                        send_error(
                            outgoing,
                            request_id,
                            ErrorCode::InvalidMessage,
                            "message is not valid Renoa JSON",
                        )
                        .await;
                        continue;
                    }
                }
            }
            Some(Err(_)) | None => break,
        };
        let Some(operation) = crate::json_ws::into_operation(message) else {
            send_error(
                outgoing,
                None,
                ErrorCode::InvalidMessage,
                "identity may only be established once",
            )
            .await;
            continue;
        };
        dispatch_operation(&state, outgoing, cancelled, &context, operation).await;
    }
}

async fn dispatch_operation(
    state: &Arc<CoordinatorState>,
    outgoing: &Outgoing,
    cancelled: &CancellationToken,
    context: &MessageContext<'_>,
    operation: JsonOperation,
) {
    match (context.peer, operation) {
        (peer, JsonOperation::ListTargets { request_id }) => {
            crate::task_opening::handle_list_targets(
                state,
                outgoing,
                peer,
                context.connection_id,
                request_id,
            )
            .await;
        }
        (
            PeerIdentity::Surface {
                principal_id,
                surface,
            },
            JsonOperation::Surface {
                request_id,
                operation,
            },
        ) => {
            handle_surface_operation(
                Arc::clone(state),
                outgoing,
                cancelled,
                SurfaceSession {
                    principal_id: *principal_id,
                    surface: surface.clone(),
                    authority: context.authority,
                    host_calls: Arc::clone(&context.host_calls),
                },
                request_id,
                operation,
            )
            .await;
        }
        (PeerIdentity::Node { node_id }, JsonOperation::Node(operation)) => {
            handle_node_operation(state, outgoing, *node_id, context.connection_id, operation)
                .await;
        }
        (PeerIdentity::Surface { .. }, JsonOperation::Node(_)) => {
            send_error(
                outgoing,
                None,
                ErrorCode::InvalidRole,
                "surface cannot issue node operations",
            )
            .await;
        }
        (PeerIdentity::Node { .. }, JsonOperation::Surface { request_id, .. }) => {
            send_error(
                outgoing,
                Some(request_id),
                ErrorCode::InvalidRole,
                "node cannot issue surface operations",
            )
            .await;
        }
    }
}

fn spawn_writer(
    mut wire_sender: futures_util::stream::SplitSink<axum::extract::ws::WebSocket, Message>,
    mut outbound: mpsc::Receiver<OutboundFrame>,
    cancelled: CancellationToken,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut keepalive = interval_at(
            Instant::now() + TRANSPORT_KEEPALIVE_INTERVAL,
            TRANSPORT_KEEPALIVE_INTERVAL,
        );
        keepalive.set_missed_tick_behavior(MissedTickBehavior::Delay);
        'writer: loop {
            tokio::select! {
                biased;
                () = cancelled.cancelled() => {
                    // Close the queue so nothing new enters, then send only
                    // what was queued before the cancel. A revocation's
                    // acknowledgement is queued before its sessions end, so
                    // it reaches the device that asked for it, and a busy
                    // task cannot keep a cancelled connection open.
                    outbound.close();
                    let _ = timeout(CLOSE_FLUSH_DEADLINE, async {
                        while let Ok(frame) = outbound.try_recv() {
                            match frame {
                                OutboundFrame::Message(message) => {
                                    if !write_frame(&mut wire_sender, &message).await {
                                        break;
                                    }
                                }
                                OutboundFrame::PreSerialized(json) => {
                                    if wire_sender.send(Message::Text(json.into())).await.is_err() {
                                        break;
                                    }
                                }
                                OutboundFrame::Flush => {}
                                // Do not flush activation bursts or anything queued behind
                                // an unsent activation burst to a cancelled/revoked peer.
                                OutboundFrame::Batch(_) => break,
                            }
                        }
                    })
                    .await;
                    break 'writer;
                }
                // Keepalive precedes `outbound.recv()` so sustained replay or
                // streaming bursts never starve server `Ping` frames (which
                // browser clients rely on to answer `Pong` and refresh liveness).
                _ = keepalive.tick() => {
                    if !send_raw(&mut wire_sender, Message::Ping(Vec::new().into())).await {
                        break 'writer;
                    }
                }
                frame = outbound.recv() => {
                    let Some(frame) = frame else { break 'writer };
                    match frame {
                        OutboundFrame::Message(message) => {
                            if !write_frame(&mut wire_sender, &message).await {
                                break 'writer;
                            }
                        }
                        OutboundFrame::PreSerialized(json) => {
                            if !send_raw(&mut wire_sender, Message::Text(json.into())).await {
                                break 'writer;
                            }
                        }
                        OutboundFrame::Flush => {
                            if !flush_raw(&mut wire_sender).await {
                                break 'writer;
                            }
                        }
                        OutboundFrame::Batch(messages) => {
                            for message in messages {
                                let ok = tokio::select! {
                                    biased;
                                    () = cancelled.cancelled() => break 'writer,
                                    ok = write_frame(&mut wire_sender, &message) => ok,
                                };
                                if !ok {
                                    break 'writer;
                                }
                            }
                        }
                    }
                }
            }
        }
        cancelled.cancel();
    })
}

async fn send_raw(
    wire_sender: &mut futures_util::stream::SplitSink<axum::extract::ws::WebSocket, Message>,
    frame: Message,
) -> bool {
    matches!(
        timeout(WRITE_DEADLINE, wire_sender.send(frame)).await,
        Ok(Ok(()))
    )
}

async fn flush_raw(
    wire_sender: &mut futures_util::stream::SplitSink<axum::extract::ws::WebSocket, Message>,
) -> bool {
    matches!(
        timeout(WRITE_DEADLINE, wire_sender.flush()).await,
        Ok(Ok(()))
    )
}

/// Sends one frame. Returns whether the connection may continue: a frame that
/// cannot be represented interoperably is replaced by an internal error and
/// ends the connection.
async fn write_frame(
    wire_sender: &mut futures_util::stream::SplitSink<axum::extract::ws::WebSocket, Message>,
    message: &ServerMessage,
) -> bool {
    if !message.has_interoperable_numbers() {
        let error = ServerMessage::Error {
            request_id: None,
            code: ErrorCode::Internal,
            message: "internal coordinator error".to_owned(),
        };
        if let Ok(json) = serde_json::to_string(&error) {
            let _ = send_raw(wire_sender, Message::Text(json.into())).await;
        }
        return false;
    }
    let Ok(json) = serde_json::to_string(message) else {
        return false;
    };
    send_raw(wire_sender, Message::Text(json.into())).await
}

#[cfg(test)]
mod tests;
