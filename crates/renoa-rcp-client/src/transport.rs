use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex as StdMutex, PoisonError},
    time::Duration,
};

use futures_util::{SinkExt as _, StreamExt as _};
use renoa_protocol::{CommandId, LiveActivity};
use renoa_rcp_wire::{
    ClientMessage, MAX_APPLICATION_MESSAGE_BYTES, ServerMessage, TaskEvent, TaskId,
};
use tokio::{
    sync::{
        Mutex,
        mpsc::{self, error::TrySendError},
        oneshot,
    },
    time::{Instant, MissedTickBehavior, interval_at, timeout},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Bytes, Message, protocol::WebSocketConfig},
};
use tokio_util::sync::CancellationToken;

use crate::{ClientError, SurfaceEvent};

pub(crate) type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
pub(crate) type Waiters =
    Arc<Mutex<HashMap<u64, oneshot::Sender<Result<ServerMessage, ClientError>>>>>;
pub(crate) type LiveTasks = Arc<StdMutex<HashSet<TaskId>>>;

pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const TRANSPORT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
/// Maximum silence from the coordinator before the client closes the link
/// (3x `TRANSPORT_KEEPALIVE_INTERVAL`). Any inbound frame resets this deadline.
const TRANSPORT_LIVENESS_TIMEOUT: Duration = Duration::from_secs(90);

/// Maximum durable task events buffered in memory when the `Events` consumer is
/// busy (for example while attaching multiple tasks before polling `Events`).
/// Exceeding this bound ends the connection so the surface reconnects and
/// replays from its durable cursor without unbounded memory growth.
const MAX_PENDING_DURABLE_EVENTS: usize = 16_384;
/// Maximum ephemeral live activity frames buffered while `Events` is full;
/// additional live frames are dropped per RCP rule 25.
const MAX_PENDING_LIVE_EVENTS: usize = 256;
const EVENT_DRAIN_BURST: usize = 32;

enum InboundFrame {
    Message(Box<ServerMessage>),
    Ping(Bytes),
    Pong,
}

/// Non-blocking staging queue between the WebSocket reader and the `Events`
/// channel so a full `Events` buffer never blocks RPC reply dispatch, outbound
/// requests, or keepalive handling.
struct EventQueue {
    pending: VecDeque<SurfaceEvent>,
    live_count: usize,
    max_durable: usize,
    max_live: usize,
}

impl EventQueue {
    fn new(max_durable: usize, max_live: usize) -> Self {
        Self {
            pending: VecDeque::new(),
            live_count: 0,
            max_durable,
            max_live,
        }
    }

    fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    fn push_task(
        &mut self,
        event: TaskEvent,
        events: &mpsc::Sender<Result<SurfaceEvent, ClientError>>,
    ) -> Result<(), ClientError> {
        let item = SurfaceEvent::Task(Box::new(event));
        if self.pending.is_empty() {
            match events.try_send(Ok(item)) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(Ok(item))) => {
                    if self.max_durable == 0 {
                        return Err(event_buffer_exceeded());
                    }
                    self.pending.push_back(item);
                    return Ok(());
                }
                Err(TrySendError::Full(Err(error))) => return Err(error),
                Err(TrySendError::Closed(_)) => return Err(disconnected()),
            }
        }
        if events.is_closed() {
            return Err(disconnected());
        }
        let durable_count = self.pending.len().saturating_sub(self.live_count);
        if durable_count >= self.max_durable {
            return Err(event_buffer_exceeded());
        }
        self.pending.push_back(item);
        Ok(())
    }

    fn push_live(
        &mut self,
        task_id: TaskId,
        command_id: CommandId,
        activity: LiveActivity,
        events: &mpsc::Sender<Result<SurfaceEvent, ClientError>>,
    ) -> Result<(), ClientError> {
        let item = SurfaceEvent::Live {
            task_id,
            command_id,
            activity,
        };
        if self.pending.is_empty() {
            match events.try_send(Ok(item)) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(Ok(item))) => {
                    if self.live_count < self.max_live {
                        self.pending.push_back(item);
                        self.live_count += 1;
                    }
                    return Ok(());
                }
                Err(TrySendError::Full(Err(error))) => return Err(error),
                Err(TrySendError::Closed(_)) => return Err(disconnected()),
            }
        }
        if events.is_closed() {
            return Err(disconnected());
        }
        if self.live_count < self.max_live {
            self.pending.push_back(item);
            self.live_count += 1;
        }
        Ok(())
    }

    fn drain_with_permit(
        &mut self,
        permit: mpsc::Permit<'_, Result<SurfaceEvent, ClientError>>,
        events: &mpsc::Sender<Result<SurfaceEvent, ClientError>>,
    ) -> Result<(), ClientError> {
        let Some(first) = self.pending.pop_front() else {
            return Ok(());
        };
        if matches!(first, SurfaceEvent::Live { .. }) {
            self.live_count = self.live_count.saturating_sub(1);
        }
        permit.send(Ok(first));
        for _ in 1..EVENT_DRAIN_BURST {
            let Some(item) = self.pending.pop_front() else {
                break;
            };
            let is_live = matches!(item, SurfaceEvent::Live { .. });
            match events.try_send(Ok(item)) {
                Ok(()) => {
                    if is_live {
                        self.live_count = self.live_count.saturating_sub(1);
                    }
                }
                Err(TrySendError::Full(Ok(item))) => {
                    self.pending.push_front(item);
                    break;
                }
                Err(TrySendError::Full(Err(error))) => return Err(error),
                Err(TrySendError::Closed(_)) => return Err(disconnected()),
            }
        }
        Ok(())
    }

    async fn flush_on_close(
        self,
        events: &mpsc::Sender<Result<SurfaceEvent, ClientError>>,
        reason: ClientError,
    ) {
        for item in self.pending {
            if events.send(Ok(item)).await.is_err() {
                return;
            }
        }
        let _ = events.send(Err(reason)).await;
    }
}

pub(crate) async fn run(
    mut socket: Socket,
    mut outbound: mpsc::Receiver<ClientMessage>,
    events: mpsc::Sender<Result<SurfaceEvent, ClientError>>,
    waiters: Waiters,
    live_tasks: LiveTasks,
    closed: CancellationToken,
) {
    let mut keepalive = interval_at(
        Instant::now() + TRANSPORT_KEEPALIVE_INTERVAL,
        TRANSPORT_KEEPALIVE_INTERVAL,
    );
    keepalive.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let liveness = tokio::time::sleep(TRANSPORT_LIVENESS_TIMEOUT);
    tokio::pin!(liveness);
    let mut event_queue = EventQueue::new(MAX_PENDING_DURABLE_EVENTS, MAX_PENDING_LIVE_EVENTS);

    let reason = loop {
        tokio::select! {
            permit = events.reserve(), if !event_queue.is_empty() => match permit {
                Ok(permit) => {
                    if let Err(error) = event_queue.drain_with_permit(permit, &events) {
                        break error;
                    }
                }
                Err(_) => break disconnected(),
            },
            message = outbound.recv() => {
                let Some(message) = message else { break disconnected() };
                if let Err(error) = send(&mut socket, &message).await {
                    break error;
                }
            }
            _ = keepalive.tick() => {
                if let Err(error) = send_ping(&mut socket).await {
                    break error;
                }
            }
            () = &mut liveness => {
                break ClientError::Transport("coordinator liveness check timed out".to_owned());
            }
            frame = next_frame(&mut socket) => match frame {
                Ok(frame) => {
                    liveness
                        .as_mut()
                        .reset(Instant::now() + TRANSPORT_LIVENESS_TIMEOUT);
                    match frame {
                        InboundFrame::Ping(payload) => {
                            if let Err(error) = send_pong(&mut socket, payload).await {
                                break error;
                            }
                        }
                        InboundFrame::Pong => {}
                        InboundFrame::Message(message) => {
                            if let Err(error) = dispatch(
                                *message,
                                &events,
                                &mut event_queue,
                                &waiters,
                                &live_tasks,
                            )
                            .await
                            {
                                break error;
                            }
                        }
                    }
                }
                Err(error) => break error,
            }
        }
    };
    closed.cancel();
    // Drop `outbound` BEFORE draining `waiters` so any concurrent `Connection::request`
    // either registered its waiter before this point (and is drained below) or sees
    // `SendError` immediately and removes its own waiter instead of deadlocking
    // while `socket.close` or `flush_on_close` waits on a full `events` channel.
    drop(outbound);
    for (_, waiter) in waiters.lock().await.drain() {
        let _ = waiter.send(Err(reason.clone()));
    }
    let _ = timeout(CLOSE_TIMEOUT, socket.close(None)).await;
    drop(socket);
    event_queue.flush_on_close(&events, reason).await;
}

async fn dispatch(
    message: ServerMessage,
    events: &mpsc::Sender<Result<SurfaceEvent, ClientError>>,
    event_queue: &mut EventQueue,
    waiters: &Waiters,
    live_tasks: &LiveTasks,
) -> Result<(), ClientError> {
    let request_id = match message {
        ServerMessage::TaskEvent { event } => {
            return event_queue.push_task(event, events);
        }
        ServerMessage::LiveActivity {
            task_id,
            command_id,
            activity,
        } if live_tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&task_id) =>
        {
            return event_queue.push_live(task_id, command_id, activity, events);
        }
        ServerMessage::Error {
            request_id: None,
            code,
            message,
        } => {
            return Err(ClientError::Rejected { code, message });
        }
        other => match response_request_id(&other) {
            Some(request_id) => (request_id, other),
            None => {
                return Err(ClientError::Protocol(
                    "coordinator sent a node-only, session or unrequested message to a surface"
                        .to_owned(),
                ));
            }
        },
    };
    let (request_id, message) = request_id;
    let Some(waiter) = waiters.lock().await.remove(&request_id) else {
        return Err(ClientError::Protocol(format!(
            "coordinator answered unknown request {request_id}"
        )));
    };
    let result = match message {
        ServerMessage::Error { code, message, .. } => Err(ClientError::Rejected { code, message }),
        message => Ok(message),
    };
    let _ = waiter.send(result);
    Ok(())
}

const fn response_request_id(message: &ServerMessage) -> Option<u64> {
    match message {
        ServerMessage::Error {
            request_id: Some(request_id),
            ..
        }
        | ServerMessage::TaskList { request_id, .. }
        | ServerMessage::TargetList { request_id, .. }
        | ServerMessage::TaskOpened { request_id, .. }
        | ServerMessage::TaskDeleted { request_id, .. }
        | ServerMessage::DeviceList { request_id, .. }
        | ServerMessage::DeviceRevoked { request_id, .. }
        | ServerMessage::Attached { request_id, .. }
        | ServerMessage::CommandAccepted { request_id, .. }
        | ServerMessage::StopAccepted { request_id, .. }
        | ServerMessage::HostAnswer { request_id, .. }
        | ServerMessage::ShareLinkIssued { request_id, .. }
        | ServerMessage::DeviceApproved { request_id, .. }
        | ServerMessage::PushTokenSet { request_id }
        | ServerMessage::PushTokenCleared { request_id }
        | ServerMessage::NoticeKeySet { request_id }
        | ServerMessage::NoticeList { request_id, .. }
        | ServerMessage::NoticeAcknowledged { request_id } => Some(*request_id),
        ServerMessage::Error {
            request_id: None, ..
        }
        | ServerMessage::Enrolled { .. }
        | ServerMessage::DeviceChallenge { .. }
        | ServerMessage::Authenticated { .. }
        | ServerMessage::ExecutionEventsAccepted { .. }
        | ServerMessage::ExecutionAcknowledged { .. }
        | ServerMessage::Execute { .. }
        | ServerMessage::HostCall { .. }
        | ServerMessage::Stop { .. }
        | ServerMessage::TaskEvent { .. }
        | ServerMessage::LiveActivity { .. }
        | ServerMessage::WakeRequested { .. }
        | ServerMessage::NoticeKeys { .. }
        | ServerMessage::NoticePut { .. }
        | ServerMessage::NoticesWithdrawn { .. } => None,
    }
}

pub(crate) async fn open(endpoint: &str) -> Result<Socket, ClientError> {
    let websocket = WebSocketConfig::default()
        .max_message_size(Some(MAX_APPLICATION_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_APPLICATION_MESSAGE_BYTES));
    let (socket, _) = timeout(
        CONNECT_TIMEOUT,
        connect_async_with_config(endpoint, Some(websocket), false),
    )
    .await
    .map_err(|_| ClientError::Transport("coordinator connection timed out".to_owned()))?
    .map_err(|error| ClientError::Transport(error.to_string()))?;
    Ok(socket)
}

pub(crate) async fn send(socket: &mut Socket, message: &ClientMessage) -> Result<(), ClientError> {
    let json =
        serde_json::to_string(message).map_err(|error| ClientError::Protocol(error.to_string()))?;
    send_frame(socket, Message::Text(json.into())).await
}

async fn send_ping(socket: &mut Socket) -> Result<(), ClientError> {
    send_frame(socket, Message::Ping(Bytes::new())).await
}

async fn send_pong(socket: &mut Socket, payload: Bytes) -> Result<(), ClientError> {
    send_frame(socket, Message::Pong(payload)).await
}

async fn send_frame(socket: &mut Socket, frame: Message) -> Result<(), ClientError> {
    timeout(WRITE_TIMEOUT, socket.send(frame))
        .await
        .map_err(|_| ClientError::Transport("coordinator write timed out".to_owned()))?
        .map_err(|error| ClientError::Transport(error.to_string()))
}

/// Reads the next WebSocket frame without writing to the sink, so this future
/// is cancel-safe inside `tokio::select!`.
async fn next_frame(socket: &mut Socket) -> Result<InboundFrame, ClientError> {
    match socket.next().await {
        Some(Ok(Message::Text(json))) => serde_json::from_str(&json)
            .map(|message| InboundFrame::Message(Box::new(message)))
            .map_err(|error| ClientError::Protocol(error.to_string())),
        Some(Ok(Message::Ping(payload))) => Ok(InboundFrame::Ping(payload)),
        Some(Ok(Message::Pong(_))) => Ok(InboundFrame::Pong),
        Some(Ok(Message::Close(_))) | None => Err(disconnected()),
        Some(Err(error)) => Err(ClientError::Transport(error.to_string())),
        Some(Ok(Message::Binary(_) | Message::Frame(_))) => Err(ClientError::Protocol(
            "coordinator sent a non-text frame".to_owned(),
        )),
    }
}

pub(crate) async fn receive(socket: &mut Socket) -> Result<ServerMessage, ClientError> {
    loop {
        match next_frame(socket).await? {
            InboundFrame::Message(message) => return Ok(*message),
            InboundFrame::Ping(payload) => send_pong(socket, payload).await?,
            InboundFrame::Pong => {}
        }
    }
}

pub(crate) fn disconnected() -> ClientError {
    ClientError::Transport("the coordinator connection ended".to_owned())
}

fn event_buffer_exceeded() -> ClientError {
    ClientError::Transport(
        "event buffer exceeded; reconnect and replay from last cursor".to_owned(),
    )
}

#[cfg(test)]
mod tests;
