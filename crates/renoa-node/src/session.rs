use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::{SinkExt, StreamExt};
use renoa_protocol::{CommandEnvelope, CommandId, TargetCard};
use renoa_rcp_wire::{
    ClientMessage, DeviceCredentials, JSON_WS_VERSION, MAX_APPLICATION_MESSAGE_BYTES,
    ServerMessage, TaskId,
};
use tokio::{
    sync::{broadcast, broadcast::error::RecvError, watch},
    task::JoinSet,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};
use tokio_util::sync::CancellationToken;

use crate::{
    agent_link::{Answer, LinkSession},
    bridge::{NodeError, NodeRuntime},
    execution::{ExecutionTask, finish_execution, schedule_pending},
    live::LiveFrame,
    node_log,
    steering::RunningTasks,
};
use publication::{Publication, refresh_publications, send_live, send_pending};

mod host_calls;
use host_calls::{HostCalls, IncomingCall};

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
const AGENT_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

pub(crate) enum SessionEnd {
    Disconnected {
        reason: String,
        connected_for: Option<Duration>,
    },
    Shutdown,
}

#[allow(
    clippy::too_many_arguments,
    reason = "these values are the complete state of one reconnectable node session"
)]
pub(crate) async fn serve_session(
    endpoint: &str,
    credentials: &DeviceCredentials,
    runtime: Arc<NodeRuntime>,
    shutdown: &CancellationToken,
    drain: &CancellationToken,
    commits: &mut watch::Receiver<u64>,
    tasks: &mut JoinSet<ExecutionTask>,
    running: &mut RunningTasks,
) -> Result<SessionEnd, NodeError> {
    let mut authenticated_at = None;
    let result = serve_session_inner(
        endpoint,
        credentials,
        runtime,
        shutdown,
        drain,
        commits,
        tasks,
        running,
        &mut authenticated_at,
    )
    .await;
    match result {
        Err(NodeError::Transport(reason)) => Ok(SessionEnd::Disconnected {
            reason,
            connected_for: authenticated_at.map(|started: Instant| started.elapsed()),
        }),
        result => result,
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "these values are the complete state of one reconnectable node session"
)]
async fn serve_session_inner(
    endpoint: &str,
    credentials: &DeviceCredentials,
    runtime: Arc<NodeRuntime>,
    shutdown: &CancellationToken,
    drain: &CancellationToken,
    commits: &mut watch::Receiver<u64>,
    tasks: &mut JoinSet<ExecutionTask>,
    running: &mut RunningTasks,
    authenticated_at: &mut Option<Instant>,
) -> Result<SessionEnd, NodeError> {
    let websocket = WebSocketConfig::default()
        .max_message_size(Some(MAX_APPLICATION_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_APPLICATION_MESSAGE_BYTES));
    let (mut socket, _) = connect_async_with_config(endpoint, Some(websocket), false)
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
        _ => {
            return Err(NodeError::Protocol(
                "coordinator did not authenticate the node".to_owned(),
            ));
        }
    }
    *authenticated_at = Some(Instant::now());
    node_log::event("info", "coordinator_connected", &serde_json::json!({}));
    let mut advertised = None;
    advertise(&mut socket, &runtime, &mut advertised).await?;
    send_client(&mut socket, &ClientMessage::ServeHostControl).await?;
    let mut host_calls = HostCalls::new(Arc::clone(&runtime));
    let mut agent_refresh = tokio::time::interval(AGENT_REFRESH_INTERVAL);
    agent_refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let mut live = runtime.live.subscribe();
    let mut publications = HashMap::new();
    refresh_publications(&runtime, &mut publications).await?;
    send_pending(&mut socket, &runtime.state, &mut live, &mut publications).await?;
    let mut link = runtime.link.open();

    loop {
        tokio::select! {
            // Polled in order, so a queued frame never waits behind a commit.
            // The order of frames against records does not rest on this:
            // `send_pending` sends the frames already queued before the
            // records it has read.
            biased;
            () = shutdown.cancelled() => return Ok(SessionEnd::Shutdown),
            request = link.next_message() => send_client(&mut socket, &request).await?,
            frame = live.recv() => match frame {
                Ok(frame) => send_live(&mut socket, frame).await?,
                // Dropped frames are the surface's gap to notice; nothing is replayed.
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => {
                    return Err(NodeError::Protocol("local live channel closed".to_owned()));
                }
            },
            changed = commits.changed() => {
                if changed.is_err() {
                    return Err(NodeError::Protocol("local commit signal closed".to_owned()));
                }
                refresh_publications(&runtime, &mut publications).await?;
                send_pending(&mut socket, &runtime.state, &mut live, &mut publications).await?;
            }
            completed = tasks.join_next(), if !tasks.is_empty() => {
                if let Some(completed) = completed {
                    finish_execution(completed, running)?;
                    schedule_pending(Arc::clone(&runtime), tasks, running).await?;
                }
            }
            _ = agent_refresh.tick() => advertise(&mut socket, &runtime, &mut advertised).await?,
            answer = host_calls.finished(), if !host_calls.is_idle() => {
                if let Some(answer) = answer {
                    send_text(&mut socket, answer).await?;
                }
            }
            message = receive_server(&mut socket) => {
                let message = message?;
                handle_server_message(
                    &mut socket,
                    &runtime,
                    drain,
                    tasks,
                    running,
                    &mut publications,
                    &mut link,
                    &mut host_calls,
                    &mut live,
                    message,
                ).await?;
            }
            // Drained: every command this node took has finished and it takes no
            // more. Last, so what is ready to send goes first; the rest is sent
            // by the next node that connects.
            () = drain.cancelled(), if tasks.is_empty() => return Ok(SessionEnd::Shutdown),
        }
    }
}

/// Advertises the Host's agents when they differ from this connection's last
/// advertisement. The Host has no change notification, so the session polls.
async fn advertise(
    socket: &mut Socket,
    runtime: &NodeRuntime,
    advertised: &mut Option<Vec<TargetCard>>,
) -> Result<(), NodeError> {
    let targets = match runtime.advertised_targets().await {
        Ok(targets) => targets,
        Err(error) => {
            // Existing tasks keep executing; the next poll retries the listing.
            node_log::event(
                "warn",
                "targets_unavailable",
                &serde_json::json!({ "error": error.to_string() }),
            );
            return Ok(());
        }
    };
    if advertised.as_ref() == Some(&targets) {
        return Ok(());
    }
    send_client(
        socket,
        &ClientMessage::AdvertiseTargets {
            targets: targets.clone(),
        },
    )
    .await?;
    node_log::event(
        "info",
        "targets_advertised",
        &serde_json::json!({
            "targets": targets.iter().map(|card| card.target.as_str()).collect::<Vec<_>>(),
        }),
    );
    *advertised = Some(targets);
    Ok(())
}

/// Records a stop and cancels its command, then acknowledges it: the
/// acknowledgement is sent only once the stop is durable here.
async fn stop(
    socket: &mut Socket,
    runtime: &NodeRuntime,
    task_id: TaskId,
    command_id: CommandId,
) -> Result<(), NodeError> {
    runtime.stop(task_id, command_id).await?;
    send_client(
        socket,
        &ClientMessage::AcknowledgeStop {
            task_id,
            command_id,
        },
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "these values are the complete state of one authenticated node session"
)]
async fn handle_server_message(
    socket: &mut Socket,
    runtime: &Arc<NodeRuntime>,
    drain: &CancellationToken,
    tasks: &mut JoinSet<ExecutionTask>,
    running: &mut RunningTasks,
    publications: &mut HashMap<CommandId, Publication>,
    link: &mut LinkSession,
    host_calls: &mut HostCalls,
    live: &mut broadcast::Receiver<LiveFrame>,
    message: ServerMessage,
) -> Result<(), NodeError> {
    match message {
        ServerMessage::Execute { task_id, command } => {
            handle_execute(runtime, drain, tasks, running, task_id, command).await?;
            refresh_publications(runtime, publications).await?;
            send_pending(socket, &runtime.state, live, publications).await?;
        }
        ServerMessage::ExecutionAcknowledged { command_id } => {
            acknowledge_admission(runtime, publications, command_id).await?;
        }
        ServerMessage::ExecutionEventsAccepted {
            command_id,
            through_execution_sequence,
        } => {
            events_accepted(
                runtime,
                publications,
                command_id,
                through_execution_sequence,
            )
            .await?;
            send_pending(socket, &runtime.state, live, publications).await?;
        }
        ServerMessage::Stop {
            task_id,
            command_id,
        } => stop(socket, runtime, task_id, command_id).await?,
        ServerMessage::HostCall {
            call_id,
            principal_id,
            method,
            path,
            body,
        } => {
            let call = IncomingCall {
                call_id,
                principal_id,
                method,
                path,
                body,
            };
            host_calls.start(call);
        }
        ServerMessage::TargetList {
            request_id,
            targets,
        } => link.answer(request_id, Answer::Targets(targets))?,
        ServerMessage::NoticeKeys { request_id, keys } => {
            link.answer(request_id, Answer::NoticeKeys(keys))?;
        }
        ServerMessage::CommandAccepted { request_id, .. }
        | ServerMessage::WakeRequested { request_id }
        | ServerMessage::NoticePut { request_id }
        | ServerMessage::NoticesWithdrawn { request_id } => {
            link.answer(request_id, Answer::Accepted)?;
        }
        // An error that names a request is that request's refusal; any other
        // ends the session.
        ServerMessage::Error {
            request_id: Some(request_id),
            code,
            message,
        } => link.answer(request_id, Answer::Refused { code, message })?,
        ServerMessage::Error { code, message, .. } => {
            return Err(NodeError::Rejected { code, message });
        }
        ServerMessage::Authenticated { .. }
        | ServerMessage::DeviceChallenge { .. }
        | ServerMessage::DeviceList { .. }
        | ServerMessage::DeviceRevoked { .. }
        | ServerMessage::Enrolled { .. }
        | ServerMessage::TaskList { .. }
        | ServerMessage::TaskOpened { .. }
        | ServerMessage::TaskDeleted { .. }
        | ServerMessage::Attached { .. }
        | ServerMessage::StopAccepted { .. }
        | ServerMessage::HostAnswer { .. }
        | ServerMessage::ShareLinkIssued { .. }
        | ServerMessage::DeviceApproved { .. }
        | ServerMessage::PushTokenSet { .. }
        | ServerMessage::PushTokenCleared { .. }
        | ServerMessage::NoticeKeySet { .. }
        | ServerMessage::NoticeList { .. }
        | ServerMessage::NoticeAcknowledged { .. }
        | ServerMessage::LiveActivity { .. }
        | ServerMessage::TaskEvent { .. } => {
            return Err(NodeError::Protocol(
                "coordinator sent a surface-only message to a node".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Advances `command_id`'s publication through the events the coordinator
/// accepted, which must be exactly the batch in flight.
async fn events_accepted(
    runtime: &Arc<NodeRuntime>,
    publications: &mut HashMap<CommandId, Publication>,
    command_id: CommandId,
    through_execution_sequence: u64,
) -> Result<(), NodeError> {
    let publication = publications.get_mut(&command_id).ok_or_else(|| {
        NodeError::Protocol(format!(
            "received event acknowledgement for unknown command {command_id}"
        ))
    })?;
    let expected = publication.event_in_flight.ok_or_else(|| {
        NodeError::Protocol(format!(
            "received unsolicited event acknowledgement for command {command_id}"
        ))
    })?;
    if through_execution_sequence != expected {
        return Err(NodeError::Protocol(format!(
            "event acknowledgement for command {command_id} ended at sequence \
             {through_execution_sequence}, expected {expected}"
        )));
    }
    runtime
        .state
        .advance_publication(command_id, through_execution_sequence)
        .await?;
    publication.record.published_through = Some(through_execution_sequence);
    publication.event_in_flight = None;
    refresh_publications(runtime, publications).await?;
    Ok(())
}

async fn acknowledge_admission(
    runtime: &Arc<NodeRuntime>,
    publications: &mut HashMap<CommandId, Publication>,
    command_id: CommandId,
) -> Result<(), NodeError> {
    let publication = publications.get_mut(&command_id).ok_or_else(|| {
        NodeError::Protocol(format!(
            "received admission acknowledgement for unknown command {command_id}"
        ))
    })?;
    if !publication.admission_in_flight {
        return Err(NodeError::Protocol(format!(
            "received unsolicited admission acknowledgement for command {command_id}"
        )));
    }
    runtime.state.acknowledge_admission(command_id).await?;
    publication.record.admission_acked = true;
    publication.admission_in_flight = false;
    refresh_publications(runtime, publications).await?;
    Ok(())
}

async fn handle_execute(
    runtime: &Arc<NodeRuntime>,
    drain: &CancellationToken,
    tasks: &mut JoinSet<ExecutionTask>,
    running: &mut RunningTasks,
    task_id: TaskId,
    command: CommandEnvelope,
) -> Result<(), NodeError> {
    if drain.is_cancelled() {
        // Not admitted and so not acknowledged: the coordinator keeps it queued
        // and sends it again to the next node that connects.
        node_log::event(
            "info",
            "execution_deferred",
            &serde_json::json!({
                "task_id": task_id.to_string(),
                "command_id": command.command_id.to_string(),
            }),
        );
        return Ok(());
    }
    let binding = runtime.proposed_binding(&command.target)?;
    let command_id = command.command_id;
    runtime.state.admit(task_id, command, binding).await?;
    runtime.state.require_admission_ack(command_id).await?;
    runtime.signal_commit();
    schedule_pending(Arc::clone(runtime), tasks, running).await?;
    Ok(())
}

async fn send_client(socket: &mut Socket, message: &ClientMessage) -> Result<(), NodeError> {
    send_text(socket, serde_json::to_string(message)?).await
}

async fn send_text(socket: &mut Socket, json: String) -> Result<(), NodeError> {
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
                if socket.send(Message::Pong(payload)).await.is_err() {
                    return Err(NodeError::Transport(
                        "connection closed while answering a ping".to_owned(),
                    ));
                }
            }
            Some(Ok(Message::Pong(_))) => {}
            Some(Ok(Message::Close(frame))) => {
                return Err(NodeError::Transport(match frame {
                    Some(frame) => format!("coordinator closed: {}", frame.reason),
                    None => "coordinator closed the WebSocket".to_owned(),
                }));
            }
            Some(Err(error)) => return Err(NodeError::Transport(error.to_string())),
            None => {
                return Err(NodeError::Transport(
                    "coordinator connection ended".to_owned(),
                ));
            }
            Some(Ok(Message::Binary(_) | Message::Frame(_))) => {
                return Err(NodeError::Protocol(
                    "coordinator sent a non-JSON WebSocket message".to_owned(),
                ));
            }
        }
    }
}

mod publication;
#[cfg(test)]
mod tests;
