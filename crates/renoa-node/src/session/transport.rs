//! WebSocket connection establishment, authentication handshake, bounded writes,
//! and cancel-safe frame reading for one node session.

use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use renoa_rcp_wire::{
    ClientMessage, DeviceCredentials, JSON_WS_VERSION, MAX_APPLICATION_MESSAGE_BYTES, ServerMessage,
};
use tokio::time::timeout;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Bytes, Message, protocol::WebSocketConfig},
};
use tokio_util::sync::CancellationToken;

use crate::bridge::NodeError;

pub(super) type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
pub(super) const TRANSPORT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
/// Maximum silence from the coordinator before the node drops the link and
/// reconnects (3x `TRANSPORT_KEEPALIVE_INTERVAL`). Any inbound frame resets it.
pub(super) const TRANSPORT_LIVENESS_TIMEOUT: Duration = Duration::from_secs(90);

pub(super) enum ConnectOutcome {
    Connected(Box<Socket>),
    Shutdown,
}

pub(super) enum InboundFrame {
    Message(Box<ServerMessage>),
    Ping(Bytes),
    Pong,
}

/// Connects to the coordinator and completes node authentication, respecting
/// explicit connect/handshake timeouts as well as `shutdown` and idle `drain`.
pub(super) async fn connect_and_authenticate(
    endpoint: &str,
    credentials: &DeviceCredentials,
    shutdown: &CancellationToken,
    drain: &CancellationToken,
    tasks_empty: bool,
) -> Result<ConnectOutcome, NodeError> {
    let websocket = WebSocketConfig::default()
        .max_message_size(Some(MAX_APPLICATION_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_APPLICATION_MESSAGE_BYTES));
    let connected = tokio::select! {
        biased;
        () = shutdown.cancelled() => return Ok(ConnectOutcome::Shutdown),
        () = drain.cancelled(), if tasks_empty => return Ok(ConnectOutcome::Shutdown),
        result = timeout(CONNECT_TIMEOUT, connect_async_with_config(endpoint, Some(websocket), false)) => result,
    };
    let (mut socket, _) = connected
        .map_err(|_| NodeError::Transport("coordinator connection timed out".to_owned()))?
        .map_err(|error| NodeError::Transport(error.to_string()))?;

    let authenticated = tokio::select! {
        biased;
        () = shutdown.cancelled() => return Ok(ConnectOutcome::Shutdown),
        () = drain.cancelled(), if tasks_empty => return Ok(ConnectOutcome::Shutdown),
        result = timeout(HANDSHAKE_TIMEOUT, authenticate(&mut socket, credentials)) => result,
    };
    authenticated
        .map_err(|_| NodeError::Transport("coordinator authentication timed out".to_owned()))??;
    Ok(ConnectOutcome::Connected(Box::new(socket)))
}

async fn authenticate(
    socket: &mut Socket,
    credentials: &DeviceCredentials,
) -> Result<(), NodeError> {
    send_client(
        socket,
        &ClientMessage::Authenticate {
            version: JSON_WS_VERSION,
            credentials: credentials.clone(),
        },
    )
    .await?;
    loop {
        match next_frame(socket).await? {
            InboundFrame::Ping(payload) => send_pong(socket, payload).await?,
            InboundFrame::Pong => {}
            InboundFrame::Message(message) => match *message {
                ServerMessage::Authenticated { version } if version == JSON_WS_VERSION => {
                    return Ok(());
                }
                ServerMessage::Error { code, message, .. } => {
                    return Err(NodeError::Rejected { code, message });
                }
                _ => {
                    return Err(NodeError::Protocol(
                        "coordinator did not authenticate the node".to_owned(),
                    ));
                }
            },
        }
    }
}

pub(super) async fn send_client(
    socket: &mut Socket,
    message: &ClientMessage,
) -> Result<(), NodeError> {
    send_text(socket, serde_json::to_string(message)?).await
}

pub(super) async fn send_text(socket: &mut Socket, json: String) -> Result<(), NodeError> {
    send_frame(socket, Message::Text(json.into())).await
}

pub(super) async fn send_ping(socket: &mut Socket) -> Result<(), NodeError> {
    send_frame(socket, Message::Ping(Bytes::new())).await
}

pub(super) async fn send_pong(socket: &mut Socket, payload: Bytes) -> Result<(), NodeError> {
    send_frame(socket, Message::Pong(payload)).await
}

async fn send_frame(socket: &mut Socket, frame: Message) -> Result<(), NodeError> {
    timeout(WRITE_TIMEOUT, socket.send(frame))
        .await
        .map_err(|_| NodeError::Transport("coordinator write timed out".to_owned()))?
        .map_err(|error| NodeError::Transport(error.to_string()))
}

/// Reads the next WebSocket frame without writing to the sink, so this future
/// is cancel-safe inside `tokio::select!`.
pub(super) async fn next_frame(socket: &mut Socket) -> Result<InboundFrame, NodeError> {
    match socket.next().await {
        Some(Ok(Message::Text(json))) => Ok(InboundFrame::Message(Box::new(serde_json::from_str(
            &json,
        )?))),
        Some(Ok(Message::Ping(payload))) => Ok(InboundFrame::Ping(payload)),
        Some(Ok(Message::Pong(_))) => Ok(InboundFrame::Pong),
        Some(Ok(Message::Close(frame))) => Err(NodeError::Transport(match frame {
            Some(frame) => format!("coordinator closed: {}", frame.reason),
            None => "coordinator closed the WebSocket".to_owned(),
        })),
        Some(Err(error)) => Err(NodeError::Transport(error.to_string())),
        None => Err(NodeError::Transport(
            "coordinator connection ended".to_owned(),
        )),
        Some(Ok(Message::Binary(_) | Message::Frame(_))) => Err(NodeError::Protocol(
            "coordinator sent a non-JSON WebSocket message".to_owned(),
        )),
    }
}
