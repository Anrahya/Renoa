//! Reconnectable link-session mechanics: tracking received task cursors,
//! opening/attaching followed chats, and flushing queued outbound messages.

use std::{
    collections::{HashMap, VecDeque},
    future::Future,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use renoa_protocol::{Attachment, Author, CommandId, CommandInput, TargetRef};
use renoa_rcp_client::{ClientError, Connection, StopOutcome};
use renoa_rcp_wire::{ErrorCode, NodeId, TaskId};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

use super::{Update, replay::ReplayControl};

const DEFAULT_ORIGIN: &str = "https://renoa.live";

/// Where Renoa is: `RENOA_ORIGIN`, or renoa.live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    pub origin: String,
    pub connect: String,
}

impl Endpoints {
    pub fn from_environment() -> Self {
        Self::at(&std::env::var("RENOA_ORIGIN").unwrap_or_else(|_| DEFAULT_ORIGIN.to_owned()))
    }

    /// The coordinator at `origin` takes connections at `/connect`, over
    /// TLS unless the origin is plain HTTP.
    pub fn at(origin: &str) -> Self {
        let origin = origin.trim_end_matches('/').to_owned();
        let socket = origin
            .strip_prefix("https://")
            .map(|host| format!("wss://{host}"))
            .or_else(|| {
                origin
                    .strip_prefix("http://")
                    .map(|host| format!("ws://{host}"))
            })
            .unwrap_or_else(|| origin.clone());
        Self {
            connect: format!("{socket}/connect"),
            origin,
        }
    }
}

/// How often signing in collects, how long the link waits before trying
/// Renoa again after a failure, and how often it reads the agent list again.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    pub collect_every: Duration,
    pub retry_after: Duration,
    /// Each read shows agents that came online and retries the chats,
    /// messages and profiles a refusal held back. A connection that died
    /// without closing fails it within [`REPLY_WITHIN`].
    pub agents_every: Duration,
}

impl Pace {
    pub const APP: Self = Self {
        collect_every: Duration::from_secs(2),
        retry_after: Duration::from_secs(5),
        agents_every: Duration::from_secs(30),
    };
}

/// Why stopping an active command did not confirm a stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopProblem {
    /// Coordinator explicitly refused the stop request.
    Refused,
    /// The stop may or may not have landed (offline, timeout, or link dropped).
    Uncertain,
}

/// Sends one stop request on the current connection and maps any refusal or
/// lost-link outcome for the requesting view.
pub(super) async fn request_stop(
    connection: Connection,
    task_id: TaskId,
    command_id: CommandId,
    answered: oneshot::Sender<Result<StopOutcome, StopProblem>>,
) {
    let reply = match within(connection.stop_command(task_id, command_id)).await {
        Ok(outcome) => Ok(outcome),
        Err(ClientError::Rejected { .. }) => Err(StopProblem::Refused),
        Err(_) => Err(StopProblem::Uncertain),
    };
    let _ = answered.send(reply);
}

/// How long a call may wait for Renoa before the link counts as lost, as the
/// Android app waits (`Timeouts.reply`).
const REPLY_WITHIN: Duration = Duration::from_secs(30);

pub(super) struct Followed {
    pub(super) node_id: NodeId,
    pub(super) target: TargetRef,
    pub(super) attached: bool,
}

/// A message on its way. Its id stays the same across retries, so Renoa
/// admits it once.
pub(super) struct Outgoing {
    pub(super) task_id: TaskId,
    pub(super) command_id: CommandId,
    pub(super) text: String,
    pub(super) context: Option<String>,
    pub(super) attachments: Vec<Attachment>,
    pub(super) steer: bool,
    pub(super) sent: Option<oneshot::Sender<bool>>,
}

/// The last event received of each chat, noted as events arrive.
pub(super) type Through = Arc<Mutex<HashMap<TaskId, u64>>>;

/// Notes that `task_id` was received through `sequence`; it never moves back.
pub(super) fn note(through: &Through, task_id: TaskId, sequence: u64) {
    let mut through = through.lock().unwrap_or_else(PoisonError::into_inner);
    let last = through.entry(task_id).or_insert(sequence);
    *last = (*last).max(sequence);
}

/// Opens a chat's task, an exact retry when another app opened it first, and
/// attaches after the last event received. If the coordinator rejects a cached
/// cursor as ahead of durable history, clears it, notifies the views to drop
/// the stale snapshot, and immediately re-attaches from sequence 0.
pub(super) async fn follow(
    connection: &Connection,
    task_id: TaskId,
    chat: &mut Followed,
    through: &Through,
    replay: &mpsc::Sender<ReplayControl>,
    updates: &mpsc::UnboundedSender<Update>,
) -> Result<(), ClientError> {
    let opened = within(connection.open_task(task_id, chat.node_id, chat.target.clone())).await;
    if !settled(connection, opened).await? {
        return Ok(());
    }
    let mut after = through
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&task_id)
        .copied();
    let mut retried_from_zero = false;
    loop {
        let (ack, ready) = oneshot::channel();
        if replay
            .send(ReplayControl::Begin {
                task_id,
                after,
                ack,
            })
            .await
            .is_err()
            || ready.await.is_err()
        {
            return Err(ClientError::Transport(
                "event forwarder ended before attach".to_owned(),
            ));
        }
        match within(connection.attach_live(task_id, after)).await {
            Ok(through_sequence) => {
                if replay
                    .send(ReplayControl::Attached {
                        task_id,
                        through_sequence,
                    })
                    .await
                    .is_err()
                {
                    return Err(ClientError::Transport("event forwarder ended".to_owned()));
                }
                chat.attached = true;
                return Ok(());
            }
            Err(error) => {
                let forwarder_alive = replay.send(ReplayControl::Cancel { task_id }).await.is_ok();
                let stale_cursor = after.is_some()
                    && !retried_from_zero
                    && matches!(
                        &error,
                        ClientError::Rejected {
                            code: ErrorCode::InvalidMessage | ErrorCode::ReplayRequired,
                            ..
                        }
                    );
                let _ = settled(connection, Err::<(), _>(error)).await?;
                if !forwarder_alive {
                    return Err(ClientError::Transport("event forwarder ended".to_owned()));
                }
                if stale_cursor {
                    through
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&task_id);
                    let _ = updates.send(Update::ResetTask(task_id));
                    after = None;
                    retried_from_zero = true;
                    continue;
                }
                return Ok(());
            }
        }
    }
}

/// Sends every waiting message in order. A refusal drops a message and tells
/// its sender, or else the views; a lost link keeps it, and the rest, for the next connection.
pub(super) async fn flush(
    connection: &Connection,
    outbox: &mut VecDeque<Outgoing>,
    updates: &mpsc::UnboundedSender<Update>,
) -> Result<(), ClientError> {
    while let Some(next) = outbox.front() {
        let input = CommandInput::Text {
            text: next.text.clone(),
            context: next.context.clone(),
            author: Author::Principal,
            quiet: false,
            steer: next.steer,
            attachments: next.attachments.clone(),
        };
        let submitted = within(connection.submit(next.task_id, next.command_id, input)).await;
        let took = settled(connection, submitted).await?;
        let Some(done) = outbox.pop_front() else {
            break;
        };
        match done.sent {
            // Whoever sent it hears how it went, and shows a refusal itself.
            Some(sent) => {
                let _ = sent.send(took);
            }
            None if !took => {
                let _ = updates.send(Update::NotSent {
                    task_id: done.task_id,
                    text: done.text,
                });
            }
            None => {}
        }
    }
    Ok(())
}

/// Whether a call succeeded, when Renoa answered it: a refusal is `false`.
/// A failure that ended the connection, whatever its kind, is the error:
/// the call may have been admitted before it ended.
pub(super) async fn settled<T>(
    connection: &Connection,
    call: Result<T, ClientError>,
) -> Result<bool, ClientError> {
    match call {
        Ok(_) => Ok(true),
        Err(error @ ClientError::Transport(_)) => Err(error),
        Err(error) if ended(connection).await => Err(error),
        Err(_) => Ok(false),
    }
}

/// Whether the connection has ended. It ends before it fails its waiting
/// calls, so a call failed by the end sees it ended.
async fn ended(connection: &Connection) -> bool {
    tokio::select! {
        biased;
        () = connection.closed() => true,
        () = std::future::ready(()) => false,
    }
}

/// `call`, or a transport failure once Renoa has not answered in
/// [`REPLY_WITHIN`].
pub(super) async fn within<T>(
    call: impl Future<Output = Result<T, ClientError>>,
) -> Result<T, ClientError> {
    tokio::time::timeout(REPLY_WITHIN, call)
        .await
        .unwrap_or_else(|_| Err(ClientError::Transport("Renoa did not answer".to_owned())))
}

/// A task that ends when the link it works for does.
pub(super) struct Aborting(pub(super) JoinHandle<()>);

impl Aborting {
    pub(super) fn finished(&self) -> bool {
        self.0.is_finished()
    }
}

impl Drop for Aborting {
    fn drop(&mut self) {
        self.0.abort();
    }
}
