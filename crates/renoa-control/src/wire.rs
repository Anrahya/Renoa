use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket};
use futures_util::{StreamExt as _, stream::SplitStream};
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use crate::{
    ClientMessage, ControlError, ErrorCode, PeerIdentity, ServerMessage, TaskEvent, TaskId,
    coordinator::CoordinatorState,
};

pub(crate) const TASK_BROADCAST_CAPACITY: usize = 256;

/// One outbound item queued for a connection's WebSocket writer task.
#[derive(Debug)]
pub(crate) enum OutboundFrame {
    /// A single protocol message serialized by the writer task. Boxed so
    /// every channel slot stays 32 bytes instead of `size_of::<ServerMessage>()`.
    Message(Box<ServerMessage>),
    /// A single message already verified for interoperable numbers and encoded
    /// as JSON, avoiding double-serialization of large frames such as `HostCall`.
    PreSerialized(String),
    /// An ordered activation burst (`Authenticated`, pending executions,
    /// pending stops) enqueued in one non-blocking slot ahead of later frames.
    Batch(Vec<ServerMessage>),
    /// Flushes tungstenite's auto-queued WebSocket `Pong` response so inbound
    /// client `Ping`s are answered promptly even when no application frames are
    /// queued, without emitting a duplicate `Pong`.
    Flush,
}

impl OutboundFrame {
    /// Checks interoperable numbers and serializes `message` once. Returns
    /// `None` when `message` cannot be serialized interoperably or exceeds
    /// `max_bytes`.
    pub(crate) fn pre_serialize(message: &ServerMessage, max_bytes: usize) -> Option<Self> {
        if !message.has_interoperable_numbers() {
            return None;
        }
        let encoded = serde_json::to_string(message).ok()?;
        (encoded.len() <= max_bytes).then_some(Self::PreSerialized(encoded))
    }

    #[cfg(test)]
    pub(crate) fn into_message(self) -> ServerMessage {
        match self {
            Self::Message(message) => *message,
            Self::PreSerialized(json) => {
                serde_json::from_str(&json).expect("pre-serialized frame is valid ServerMessage")
            }
            Self::Batch(_) => panic!("expected single ServerMessage frame, got Batch"),
            Self::Flush => panic!("expected single ServerMessage frame, got Flush"),
        }
    }
}

/// Bounded handle to one connection's outbound writer queue.
#[derive(Clone)]
pub(crate) struct Outgoing(mpsc::Sender<OutboundFrame>);

impl Outgoing {
    pub(crate) fn channel(capacity: usize) -> (Self, mpsc::Receiver<OutboundFrame>) {
        let (sender, receiver) = mpsc::channel(capacity);
        (Self(sender), receiver)
    }

    pub(crate) async fn send(
        &self,
        message: ServerMessage,
    ) -> Result<(), mpsc::error::SendError<OutboundFrame>> {
        self.0.send(OutboundFrame::Message(Box::new(message))).await
    }

    pub(crate) fn try_send(
        &self,
        message: ServerMessage,
    ) -> Result<(), mpsc::error::TrySendError<OutboundFrame>> {
        self.0.try_send(OutboundFrame::Message(Box::new(message)))
    }

    pub(crate) async fn send_frame(
        &self,
        frame: OutboundFrame,
    ) -> Result<(), mpsc::error::SendError<OutboundFrame>> {
        self.0.send(frame).await
    }

    pub(crate) fn try_send_batch(
        &self,
        messages: Vec<ServerMessage>,
    ) -> Result<(), mpsc::error::TrySendError<OutboundFrame>> {
        self.0.try_send(OutboundFrame::Batch(messages))
    }

    pub(crate) fn try_send_flush(&self) -> Result<(), mpsc::error::TrySendError<OutboundFrame>> {
        self.0.try_send(OutboundFrame::Flush)
    }
}

pub(crate) enum InboundMessage {
    Application(ClientMessage),
    Ping,
    Pong,
    Closed,
    /// Not a valid client message, with the `request_id` it carries when one
    /// can be read.
    Invalid(Option<u64>),
}

/// Publishes one durable task event to any currently attached surfaces. When
/// no surface is attached to the task, nothing is allocated.
pub(crate) async fn publish_task_event(state: &CoordinatorState, event: TaskEvent) {
    let sender = state.task_senders.lock().await.get(&event.task_id).cloned();
    if let Some(sender) = sender {
        let _ = sender.send(event);
    }
}

/// Active subscription to a task's durable event stream that prunes the
/// task's broadcast entry once its last subscriber detaches.
pub(crate) struct TaskSubscription {
    state: Arc<CoordinatorState>,
    task_id: TaskId,
    receiver: Option<broadcast::Receiver<TaskEvent>>,
}

impl TaskSubscription {
    pub(crate) async fn recv(&mut self) -> Result<TaskEvent, broadcast::error::RecvError> {
        match self.receiver.as_mut() {
            Some(receiver) => receiver.recv().await,
            None => Err(broadcast::error::RecvError::Closed),
        }
    }

    /// Drops the receiver and removes the broadcaster if no receivers remain.
    pub(crate) async fn close(mut self) {
        drop(self.receiver.take());
        prune_task_sender(&self.state, self.task_id).await;
    }
}

impl Drop for TaskSubscription {
    fn drop(&mut self) {
        if let Some(receiver) = self.receiver.take() {
            drop(receiver);
            if let Ok(mut senders) = self.state.task_senders.try_lock() {
                if senders
                    .get(&self.task_id)
                    .is_some_and(|sender| sender.receiver_count() == 0)
                {
                    senders.remove(&self.task_id);
                }
            } else if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let state = Arc::clone(&self.state);
                let task_id = self.task_id;
                handle.spawn(async move {
                    prune_task_sender(&state, task_id).await;
                });
            }
        }
    }
}

pub(crate) async fn subscribe_task(
    state: &Arc<CoordinatorState>,
    task_id: TaskId,
) -> TaskSubscription {
    let receiver = state
        .task_senders
        .lock()
        .await
        .entry(task_id)
        .or_insert_with(|| broadcast::channel(TASK_BROADCAST_CAPACITY).0)
        .subscribe();
    TaskSubscription {
        state: Arc::clone(state),
        task_id,
        receiver: Some(receiver),
    }
}

async fn prune_task_sender(state: &CoordinatorState, task_id: TaskId) {
    let mut senders = state.task_senders.lock().await;
    if senders
        .get(&task_id)
        .is_some_and(|sender| sender.receiver_count() == 0)
    {
        senders.remove(&task_id);
    }
}

pub(crate) async fn cleanup_connection(
    state: &CoordinatorState,
    peer: &PeerIdentity,
    connection_id: Uuid,
) {
    let PeerIdentity::Node { node_id } = peer else {
        return;
    };
    let mut nodes = state.nodes.lock().await;
    if nodes
        .get(node_id)
        .is_some_and(|node| node.connection_id == connection_id)
    {
        nodes.remove(node_id);
    }
    // Even a connection a newer one replaced ends the calls sent on it. This
    // runs under the node table's lock, which a new call holds while it
    // registers (`host_calls::dispatch`), so no call can register on this
    // connection after its calls ended.
    state.host_calls.end_connection(connection_id);
}

pub(crate) fn classify_message(message: Message) -> InboundMessage {
    match message {
        Message::Text(json) => match serde_json::from_str::<ClientMessage>(&json) {
            Ok(message) if message.has_interoperable_numbers() => {
                InboundMessage::Application(message)
            }
            _ => InboundMessage::Invalid(ClientMessage::refused_request_id(&json)),
        },
        Message::Ping(_) => InboundMessage::Ping,
        Message::Pong(_) => InboundMessage::Pong,
        Message::Close(_) => InboundMessage::Closed,
        Message::Binary(_) => InboundMessage::Invalid(None),
    }
}

/// Reads the next JSON frame of a peer that has not finished authenticating,
/// skipping transport control frames. A malformed frame is answered as an
/// authentication failure. `None` means the connection ended or was refused.
pub(crate) async fn next_application_message(
    receiver: &mut SplitStream<WebSocket>,
    outgoing: &Outgoing,
) -> Option<ClientMessage> {
    loop {
        match receiver.next().await {
            Some(Ok(message)) => match classify_message(message) {
                InboundMessage::Application(message) => return Some(message),
                InboundMessage::Ping => {
                    let _ = outgoing.try_send_flush();
                }
                InboundMessage::Pong => {}
                InboundMessage::Closed => return None,
                InboundMessage::Invalid(_) => {
                    send_error(
                        outgoing,
                        None,
                        ErrorCode::AuthenticationFailed,
                        "authentication failed",
                    )
                    .await;
                    return None;
                }
            },
            Some(Err(_)) | None => return None,
        }
    }
}

/// Sends the answer to one request: its response, or its error under the
/// request's id.
pub(crate) async fn send_reply(
    outgoing: &Outgoing,
    request_id: u64,
    result: Result<ServerMessage, ControlError>,
) {
    match result {
        Ok(message) => {
            let _ = outgoing.send(message).await;
        }
        Err(error) => send_control_error(outgoing, Some(request_id), &error).await,
    }
}

pub(crate) async fn send_control_error(
    outgoing: &Outgoing,
    request_id: Option<u64>,
    error: &ControlError,
) {
    let code = error.protocol_code();
    let message = if code == ErrorCode::Internal {
        "internal coordinator error".to_owned()
    } else {
        error.to_string()
    };
    send_error(outgoing, request_id, code, message).await;
}

pub(crate) async fn send_error(
    outgoing: &Outgoing,
    request_id: Option<u64>,
    code: ErrorCode,
    message: impl Into<String>,
) {
    let _ = outgoing
        .send(ServerMessage::Error {
            request_id,
            code,
            message: message.into(),
        })
        .await;
}
