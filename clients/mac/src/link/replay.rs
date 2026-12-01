//! Buffers each task's initial replay suffix until its `Attached` boundary
//! arrives so history is delivered to the views as one batch without flicker.

use std::{collections::HashMap, sync::Arc};

use renoa_protocol::{CommandId, ExecutionEventKind, LiveActivity};
use renoa_rcp_client::{Events, SurfaceEvent};
use renoa_rcp_wire::{TaskEvent, TaskEventKind, TaskId};
use tokio::sync::{Notify, mpsc, oneshot};

use super::{
    Update,
    session::{Through, note},
};

/// `follow` runs sequentially and awaits each `Begin` acknowledgement, so at
/// most two replay control messages can be in flight at once.
pub(super) const REPLAY_CONTROL_CAPACITY: usize = 16;

/// Caps buffered replay events for one chat before flushing an incremental chunk.
const MAX_REPLAY_BATCH: usize = 8_192;

/// Caps buffered ephemeral live frames while a chat is still finishing replay.
const MAX_TRAILING_LIVE: usize = 256;

/// Control messages from `follow` to `forward` so replayed history for each
/// chat is held until its `through_sequence` arrives and delivered together.
pub(super) enum ReplayControl {
    Begin {
        task_id: TaskId,
        after: Option<u64>,
        ack: oneshot::Sender<()>,
    },
    Attached {
        task_id: TaskId,
        through_sequence: Option<u64>,
    },
    Cancel {
        task_id: TaskId,
    },
}

enum ReplayBoundary {
    AwaitingAttached { after: Option<u64> },
    WaitingThrough { target: u64 },
}

struct PendingReplay {
    boundary: ReplayBoundary,
    events: Vec<TaskEvent>,
    trailing_live: Vec<(CommandId, LiveActivity)>,
    highest_seen: Option<u64>,
}

/// Passes events on as they arrive, buffering each task's replay suffix until
/// its `Attached` boundary completes, notes the last sequence delivered per
/// chat, and wakes notice reads whenever an agent turn ends.
pub(super) async fn forward(
    mut events: Events,
    through: Through,
    updates: mpsc::UnboundedSender<Update>,
    refresh_notices: Arc<Notify>,
    mut control: mpsc::Receiver<ReplayControl>,
) {
    let mut pending: HashMap<TaskId, PendingReplay> = HashMap::new();
    loop {
        tokio::select! {
            biased;
            command = control.recv() => match command {
                Some(command) => {
                    if !handle_control(command, &mut pending, &through, &updates, &refresh_notices) {
                        return;
                    }
                }
                None => return,
            },
            item = events.next_event() => match item {
                Some(Ok(SurfaceEvent::Task(event))) => {
                    let task_id = event.task_id;
                    let sequence = event.sequence;
                    if let Some(entry) = pending.get_mut(&task_id) {
                        entry.highest_seen = Some(
                            entry
                                .highest_seen
                                .map_or(sequence, |seen| seen.max(sequence)),
                        );
                        entry.events.push(*event);
                        let done = matches!(
                            entry.boundary,
                            ReplayBoundary::WaitingThrough { target } if sequence >= target
                        );
                        if done {
                            if let Some(finished) = pending.remove(&task_id)
                                && !flush_replay(
                                    task_id,
                                    finished,
                                    &through,
                                    &updates,
                                    &refresh_notices,
                                )
                            {
                                return;
                            }
                        } else if entry.events.len() >= MAX_REPLAY_BATCH {
                            let chunk = std::mem::take(&mut entry.events);
                            if !deliver_events(chunk, &through, &updates, &refresh_notices) {
                                return;
                            }
                        }
                    } else if !deliver_events(vec![*event], &through, &updates, &refresh_notices) {
                        return;
                    }
                }
                Some(Ok(SurfaceEvent::Live {
                    task_id,
                    command_id,
                    activity,
                })) => {
                    if let Some(entry) = pending.get_mut(&task_id) {
                        if entry.trailing_live.len() < MAX_TRAILING_LIVE {
                            entry.trailing_live.push((command_id, activity));
                        }
                    } else if updates
                        .send(Update::Live {
                            task_id,
                            command_id,
                            activity,
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                Some(Err(_)) | None => return,
            },
        }
    }
}

fn handle_control(
    command: ReplayControl,
    pending: &mut HashMap<TaskId, PendingReplay>,
    through: &Through,
    updates: &mpsc::UnboundedSender<Update>,
    refresh_notices: &Notify,
) -> bool {
    match command {
        ReplayControl::Begin {
            task_id,
            after,
            ack,
        } => {
            pending.insert(
                task_id,
                PendingReplay {
                    boundary: ReplayBoundary::AwaitingAttached { after },
                    events: Vec::new(),
                    trailing_live: Vec::new(),
                    highest_seen: None,
                },
            );
            let _ = ack.send(());
            true
        }
        ReplayControl::Attached {
            task_id,
            through_sequence,
        } => {
            let Some(entry) = pending.get_mut(&task_id) else {
                return true;
            };
            let after = match entry.boundary {
                ReplayBoundary::AwaitingAttached { after } => after,
                ReplayBoundary::WaitingThrough { .. } => return true,
            };
            let complete = match through_sequence {
                None => true,
                Some(target) => {
                    after.is_some_and(|cursor| cursor >= target)
                        || entry.highest_seen.is_some_and(|seen| seen >= target)
                }
            };
            if complete {
                if let Some(finished) = pending.remove(&task_id) {
                    return flush_replay(task_id, finished, through, updates, refresh_notices);
                }
            } else if let Some(target) = through_sequence {
                entry.boundary = ReplayBoundary::WaitingThrough { target };
            }
            true
        }
        ReplayControl::Cancel { task_id } => {
            pending.remove(&task_id);
            true
        }
    }
}

fn flush_replay(
    task_id: TaskId,
    finished: PendingReplay,
    through: &Through,
    updates: &mpsc::UnboundedSender<Update>,
    refresh_notices: &Notify,
) -> bool {
    if !deliver_events(finished.events, through, updates, refresh_notices) {
        return false;
    }
    for (command_id, activity) in finished.trailing_live {
        if updates
            .send(Update::Live {
                task_id,
                command_id,
                activity,
            })
            .is_err()
        {
            return false;
        }
    }
    true
}

fn deliver_events(
    events: Vec<TaskEvent>,
    through: &Through,
    updates: &mpsc::UnboundedSender<Update>,
    refresh_notices: &Notify,
) -> bool {
    if events.is_empty() {
        return true;
    }
    let mut max_sequences: Vec<(TaskId, u64)> = Vec::new();
    let mut terminated = false;
    for event in &events {
        if let TaskEventKind::ExecutionEvent { event: exec, .. } = &event.kind
            && matches!(exec.kind, ExecutionEventKind::ExecutionTerminated { .. })
        {
            terminated = true;
        }
        if let Some((_, max_seq)) = max_sequences
            .iter_mut()
            .find(|(id, _)| *id == event.task_id)
        {
            *max_seq = (*max_seq).max(event.sequence);
        } else {
            max_sequences.push((event.task_id, event.sequence));
        }
    }
    if updates.send(Update::Events(events)).is_err() {
        return false;
    }
    for (task_id, max_seq) in max_sequences {
        note(through, task_id, max_seq);
    }
    if terminated {
        refresh_notices.notify_one();
    }
    true
}
