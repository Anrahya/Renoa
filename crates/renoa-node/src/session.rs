use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use renoa_protocol::{CommandEnvelope, CommandId, TargetCard};
use renoa_rcp_wire::{ClientMessage, DeviceCredentials, ServerMessage, TaskId};
use tokio::{
    sync::{broadcast, broadcast::error::RecvError, watch},
    task::JoinSet,
    time::{Instant as TokioInstant, MissedTickBehavior, interval_at},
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
mod transport;
use host_calls::{HostCalls, IncomingCall};
use transport::{
    ConnectOutcome, InboundFrame, Socket, TRANSPORT_KEEPALIVE_INTERVAL, TRANSPORT_LIVENESS_TIMEOUT,
    connect_and_authenticate, next_frame, send_client, send_ping, send_pong, send_text,
};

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
    let mut socket =
        match connect_and_authenticate(endpoint, credentials, shutdown, drain, tasks.is_empty())
            .await?
        {
            ConnectOutcome::Connected(socket) => *socket,
            ConnectOutcome::Shutdown => return Ok(SessionEnd::Shutdown),
        };
    *authenticated_at = Some(Instant::now());
    node_log::event("info", "coordinator_connected", &serde_json::json!({}));
    let mut advertised = None;
    advertise(&mut socket, &runtime, &mut advertised).await?;
    send_client(&mut socket, &ClientMessage::ServeHostControl).await?;
    let mut host_calls = HostCalls::new(Arc::clone(&runtime));
    let mut agent_refresh = tokio::time::interval(AGENT_REFRESH_INTERVAL);
    agent_refresh.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut keepalive = interval_at(
        TokioInstant::now() + TRANSPORT_KEEPALIVE_INTERVAL,
        TRANSPORT_KEEPALIVE_INTERVAL,
    );
    keepalive.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let liveness = tokio::time::sleep(TRANSPORT_LIVENESS_TIMEOUT);
    tokio::pin!(liveness);

    let mut live = runtime.live.subscribe();
    let mut publications = HashMap::new();
    refresh_publications(&runtime, &mut publications).await?;
    send_pending(&mut socket, &runtime.state, &mut live, &mut publications).await?;
    let mut link = runtime.link.open();

    loop {
        tokio::select! {
            // Shutdown, keepalive, and inbound frame reads precede outbound
            // traffic so sustained live-activity bursts never starve pings,
            // pongs, or acknowledgements, and ready inbound frames refresh
            // liveness before the timeout fires. Live-vs-record ordering
            // (RCP Locked Decision 25) is preserved by `send_pending`, which
            // flushes waiting live frames before execution records.
            biased;
            () = shutdown.cancelled() => return Ok(SessionEnd::Shutdown),
            _ = keepalive.tick() => send_ping(&mut socket).await?,
            frame = next_frame(&mut socket) => {
                let frame = frame?;
                liveness
                    .as_mut()
                    .reset(TokioInstant::now() + TRANSPORT_LIVENESS_TIMEOUT);
                match frame {
                    InboundFrame::Ping(payload) => send_pong(&mut socket, payload).await?,
                    InboundFrame::Pong => {}
                    InboundFrame::Message(message) => {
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
                            *message,
                        )
                        .await?;
                    }
                }
            }
            () = &mut liveness => {
                return Err(NodeError::Transport(
                    "coordinator liveness check timed out".to_owned(),
                ));
            }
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

mod publication;
#[cfg(test)]
mod tests;
