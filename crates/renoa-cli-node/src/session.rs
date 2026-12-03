//! WebSocket session loop between `renoa-cli-node` and the RCP coordinator.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::{SinkExt as _, StreamExt as _};
use renoa_protocol::{CommandId, ExecutionEvent};
use renoa_rcp_wire::{
    ClientMessage, DeviceCredentials, JSON_WS_VERSION, MAX_APPLICATION_MESSAGE_BYTES,
    ServerMessage, TaskId,
};
use tokio::sync::{
    broadcast::{self, error::RecvError, error::TryRecvError},
    watch,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use tokio_util::sync::CancellationToken;

use crate::{
    NodeError,
    runner::{CliRuntime, LiveFrame, RunningTasks},
    store::CommandRecord,
};

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

const MAX_LIVE_DRAIN: usize = 512;

pub(crate) enum SessionEnd {
    Disconnected {
        reason: String,
        connected_for: Option<Duration>,
    },
    Shutdown,
}

#[derive(Default)]
struct InFlight {
    admission: HashSet<CommandId>,
    events: HashMap<CommandId, u64>,
}

pub(crate) async fn serve_session(
    endpoint: &str,
    credentials: &DeviceCredentials,
    runtime: Arc<CliRuntime>,
    shutdown: &CancellationToken,
    commits: &mut watch::Receiver<u64>,
    running: &mut RunningTasks,
) -> Result<SessionEnd, NodeError> {
    let mut authenticated_at = None;
    let result = serve_inner(
        endpoint,
        credentials,
        runtime,
        shutdown,
        commits,
        running,
        &mut authenticated_at,
    )
    .await;
    match result {
        Err(NodeError::Transport(reason)) => Ok(SessionEnd::Disconnected {
            reason,
            connected_for: authenticated_at.map(|started: Instant| started.elapsed()),
        }),
        other => other,
    }
}

async fn serve_inner(
    endpoint: &str,
    credentials: &DeviceCredentials,
    runtime: Arc<CliRuntime>,
    shutdown: &CancellationToken,
    commits: &mut watch::Receiver<u64>,
    running: &mut RunningTasks,
    authenticated_at: &mut Option<Instant>,
) -> Result<SessionEnd, NodeError> {
    let ws_config = WebSocketConfig::default()
        .max_message_size(Some(MAX_APPLICATION_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_APPLICATION_MESSAGE_BYTES));
    let (mut socket, _) = connect_async_with_config(endpoint, Some(ws_config), false)
        .await
        .map_err(|error| NodeError::Transport(error.to_string()))?;

    send_client(
        &mut socket,
        &ClientMessage::Authenticate {
            version: JSON_WS_VERSION,
            credentials: credentials.clone(),
        },
    )
    .await?;
    match receive_server(&mut socket).await? {
        ServerMessage::Authenticated { version } if version == JSON_WS_VERSION => {}
        ServerMessage::Error { code, message, .. } => {
            return Err(NodeError::Rejected { code, message });
        }
        other => {
            return Err(NodeError::Protocol(format!(
                "coordinator did not authenticate CLI node: {other:?}"
            )));
        }
    }
    *authenticated_at = Some(Instant::now());

    send_client(
        &mut socket,
        &ClientMessage::AdvertiseTargets {
            targets: runtime.advertised_targets(),
        },
    )
    .await?;

    let mut live = runtime.live.subscribe();
    let mut in_flight = InFlight::default();
    running.schedule_pending(Arc::clone(&runtime)).await?;
    send_pending(&mut socket, &runtime, &mut live, &mut in_flight).await?;

    loop {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => return Ok(SessionEnd::Shutdown),
            frame = live.recv() => match frame {
                Ok(frame) => send_live(&mut socket, frame).await?,
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => {
                    return Err(NodeError::Protocol("local live channel closed".to_owned()));
                }
            },
            changed = commits.changed() => {
                if changed.is_err() {
                    return Err(NodeError::Protocol("local commit channel closed".to_owned()));
                }
                send_pending(&mut socket, &runtime, &mut live, &mut in_flight).await?;
            }
            done = running.join_next(), if !running.is_empty() => {
                if let Some(result) = done {
                    result?;
                }
                running.schedule_pending(Arc::clone(&runtime)).await?;
                send_pending(&mut socket, &runtime, &mut live, &mut in_flight).await?;
            }
            message = receive_server(&mut socket) => {
                handle_server(
                    &mut socket,
                    &runtime,
                    running,
                    &mut live,
                    &mut in_flight,
                    message?,
                )
                .await?;
            }
        }
    }
}

async fn handle_server(
    socket: &mut Socket,
    runtime: &Arc<CliRuntime>,
    running: &mut RunningTasks,
    live: &mut broadcast::Receiver<LiveFrame>,
    in_flight: &mut InFlight,
    message: ServerMessage,
) -> Result<(), NodeError> {
    match message {
        ServerMessage::Execute { task_id, command } => {
            runtime.store.admit_command(task_id, command).await?;
            // Preserve any in-flight admission acknowledgement for this command
            // so a replay arriving before the coordinator's confirmation does
            // not emit a duplicate acknowledgement.
            running.schedule_pending(Arc::clone(runtime)).await?;
            send_pending(socket, runtime, live, in_flight).await?;
        }
        ServerMessage::Stop {
            task_id,
            command_id,
        } => {
            runtime.stop(task_id, command_id).await?;
            send_client(
                socket,
                &ClientMessage::AcknowledgeStop {
                    task_id,
                    command_id,
                },
            )
            .await?;
        }
        ServerMessage::ExecutionAcknowledged { command_id } => {
            if !in_flight.admission.remove(&command_id) {
                return Err(NodeError::Protocol(format!(
                    "coordinator acknowledged admission for unexpected command {command_id}"
                )));
            }
            runtime.store.mark_admission_acked(command_id).await?;
        }
        ServerMessage::ExecutionEventsAccepted {
            command_id,
            through_execution_sequence,
        } => {
            let Some(expected) = in_flight.events.remove(&command_id) else {
                return Err(NodeError::Protocol(format!(
                    "coordinator accepted events for unexpected command {command_id}"
                )));
            };
            if through_execution_sequence != expected {
                return Err(NodeError::Protocol(format!(
                    "coordinator accepted command {command_id} through sequence {through_execution_sequence}, expected {expected}"
                )));
            }
            runtime
                .store
                .advance_publication(command_id, through_execution_sequence)
                .await?;
            send_pending(socket, runtime, live, in_flight).await?;
        }
        ServerMessage::Error { code, message, .. } => {
            return Err(NodeError::Protocol(format!(
                "coordinator error ({code:?}): {message}"
            )));
        }
        _ => {}
    }
    Ok(())
}

async fn send_pending(
    socket: &mut Socket,
    runtime: &CliRuntime,
    live: &mut broadcast::Receiver<LiveFrame>,
    in_flight: &mut InFlight,
) -> Result<(), NodeError> {
    let pending = runtime.store.load_pending_publications().await?;
    let mut blocked_tasks: HashSet<TaskId> = HashSet::new();
    for (record, events) in pending {
        send_command_pending(socket, live, in_flight, &mut blocked_tasks, record, events).await?;
    }
    Ok(())
}

async fn send_command_pending(
    socket: &mut Socket,
    live: &mut broadcast::Receiver<LiveFrame>,
    in_flight: &mut InFlight,
    blocked_tasks: &mut HashSet<TaskId>,
    record: CommandRecord,
    events: Vec<ExecutionEvent>,
) -> Result<(), NodeError> {
    let command_id = record.command.command_id;
    let task_id = record.task_id;
    if !record.admission_acked && in_flight.admission.insert(command_id) {
        send_client(
            socket,
            &ClientMessage::AcknowledgeExecution {
                task_id,
                command_id,
            },
        )
        .await?;
    }
    if blocked_tasks.contains(&task_id) {
        return Ok(());
    }
    if in_flight.events.contains_key(&command_id) {
        blocked_tasks.insert(task_id);
        return Ok(());
    }
    if events.is_empty() {
        if !record.terminal {
            blocked_tasks.insert(task_id);
        }
        return Ok(());
    }

    drain_live(socket, live).await?;
    let (batch, json) = fit_batch(task_id, command_id, events)?;
    let Some(last_seq) = batch.last().map(|ev| ev.sequence) else {
        return Ok(());
    };
    socket
        .send(Message::Text(json.into()))
        .await
        .map_err(|error| NodeError::Transport(error.to_string()))?;
    in_flight.events.insert(command_id, last_seq);
    blocked_tasks.insert(task_id);
    Ok(())
}

fn fit_batch(
    task_id: TaskId,
    command_id: CommandId,
    events: Vec<ExecutionEvent>,
) -> Result<(Vec<ExecutionEvent>, String), NodeError> {
    let envelope_overhead = serde_json::to_string(&ClientMessage::PublishExecutionEvents {
        task_id,
        command_id,
        events: Vec::new(),
    })?
    .len();
    let mut batch = Vec::new();
    let mut total = envelope_overhead;
    for event in events {
        let event_len = serde_json::to_vec(&event)?.len() + usize::from(!batch.is_empty());
        if !batch.is_empty() && total + event_len > MAX_APPLICATION_MESSAGE_BYTES {
            break;
        }
        total += event_len;
        batch.push(event);
    }
    let json = serde_json::to_string(&ClientMessage::PublishExecutionEvents {
        task_id,
        command_id,
        events: batch.clone(),
    })?;
    if json.len() > MAX_APPLICATION_MESSAGE_BYTES {
        return Err(NodeError::Protocol(format!(
            "single execution event for {command_id} exceeds {MAX_APPLICATION_MESSAGE_BYTES} bytes"
        )));
    }
    Ok((batch, json))
}

async fn drain_live(
    socket: &mut Socket,
    live: &mut broadcast::Receiver<LiveFrame>,
) -> Result<(), NodeError> {
    for _ in 0..=MAX_LIVE_DRAIN {
        match live.try_recv() {
            Ok(frame) => send_live(socket, frame).await?,
            Err(TryRecvError::Lagged(_)) => {}
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Closed) => {
                return Err(NodeError::Protocol("local live channel closed".to_owned()));
            }
        }
    }
    Ok(())
}

async fn send_live(socket: &mut Socket, frame: LiveFrame) -> Result<(), NodeError> {
    send_client(
        socket,
        &ClientMessage::PublishLiveActivity {
            task_id: frame.task_id,
            command_id: frame.command_id,
            activity: frame.activity,
        },
    )
    .await
}

async fn send_client(socket: &mut Socket, message: &ClientMessage) -> Result<(), NodeError> {
    let json = serde_json::to_string(message)?;
    socket
        .send(Message::Text(json.into()))
        .await
        .map_err(|error| NodeError::Transport(error.to_string()))
}

async fn receive_server(socket: &mut Socket) -> Result<ServerMessage, NodeError> {
    loop {
        match socket.next().await {
            Some(Ok(Message::Text(json))) => return Ok(serde_json::from_str(&json)?),
            Some(Ok(Message::Ping(payload))) => {
                socket
                    .send(Message::Pong(payload))
                    .await
                    .map_err(|error| NodeError::Transport(error.to_string()))?;
            }
            Some(Ok(Message::Pong(_))) => {}
            Some(Ok(Message::Close(frame))) => {
                let reason = frame.map_or_else(
                    || "coordinator closed websocket".to_owned(),
                    |f| format!("coordinator closed websocket ({}): {}", f.code, f.reason),
                );
                return Err(NodeError::Transport(reason));
            }
            Some(Ok(Message::Binary(_) | Message::Frame(_))) => {
                return Err(NodeError::Protocol(
                    "unexpected non-text RCP frame".to_owned(),
                ));
            }
            Some(Err(error)) => return Err(NodeError::Transport(error.to_string())),
            None => {
                return Err(NodeError::Transport(
                    "coordinator websocket ended unexpectedly".to_owned(),
                ));
            }
        }
    }
}
