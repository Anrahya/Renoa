//! Streaming one authenticated surface's attachment to a task: chunked durable
//! suffix replay followed by live journal and activity forwarding.

use std::sync::Arc;

use renoa_protocol::PrincipalId;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::{
    ControlError, ErrorCode, ServerMessage, TaskEvent, TaskEventId, TaskId,
    coordinator::CoordinatorState,
    live_activity,
    wire::{Outgoing, TaskSubscription, send_control_error, send_error, subscribe_task},
};

/// Durable events loaded per chunk during asynchronous attach replay.
const REPLAY_PAGE_SIZE: usize = 128;

const REPLAY_CHANGED_MESSAGE: &str =
    "task history changed during replay; reconnect with its last task sequence";

struct ReplayScope {
    task_id: TaskId,
    principal_id: PrincipalId,
    after_sequence: Option<u64>,
    through_sequence: Option<u64>,
    through_event_id: Option<TaskEventId>,
}

pub(crate) struct AttachRequest {
    pub(crate) request_id: u64,
    pub(crate) task_id: TaskId,
    pub(crate) after_sequence: Option<u64>,
    pub(crate) principal_id: PrincipalId,
    pub(crate) live_activity: bool,
}

pub(crate) async fn attach_surface(
    state: Arc<CoordinatorState>,
    outgoing: Outgoing,
    cancelled: CancellationToken,
    request: AttachRequest,
) -> Result<(), ControlError> {
    let AttachRequest {
        request_id,
        task_id,
        after_sequence,
        principal_id,
        live_activity: wants_live_activity,
    } = request;
    // Reject unknown tasks before allocating their broadcaster. The durable
    // cursor is read after subscription to preserve the replay-to-live boundary.
    let task = state
        .store
        .load_task_for_principal(task_id, principal_id)
        .await?;
    let mut live = subscribe_task(&state, task_id).await;
    let start = match state
        .store
        .prepare_attach(task_id, principal_id, after_sequence, REPLAY_PAGE_SIZE)
        .await
    {
        Ok(start) => start,
        Err(error) => {
            live.close().await;
            return Err(error);
        }
    };
    let scope = ReplayScope {
        task_id,
        principal_id,
        after_sequence,
        through_sequence: start.through_sequence,
        through_event_id: start.through_event_id,
    };
    // Live frames are subscribed after the durable boundary is read. A frame
    // published before a replayed record was published before this point and is
    // never received, and every record committed from here on is forwarded live,
    // after the frames that preceded it.
    let mut live_frames = if wants_live_activity {
        Some(live_activity::subscribe(&state, task_id, task.node_id).await)
    } else {
        None
    };
    if outgoing
        .send(ServerMessage::Attached {
            request_id,
            task_id,
            through_sequence: scope.through_sequence,
        })
        .await
        .is_err()
    {
        live.close().await;
        if let Some(frames) = live_frames {
            frames.close().await;
        }
        return Err(ControlError::invalid(
            "surface disconnected during attachment",
        ));
    }
    // Stream durable replay chunks and live events asynchronously so large
    // replays never head-of-line block other RPCs on this surface connection.
    tokio::spawn(async move {
        let replayed =
            replay_durable_suffix(&state, &outgoing, &cancelled, &scope, start.first_page).await;
        if replayed {
            forward_live_events(
                &outgoing,
                &cancelled,
                scope.task_id,
                scope.through_sequence,
                &mut live,
                &mut live_frames,
            )
            .await;
        }
        live.close().await;
        if let Some(frames) = live_frames {
            frames.close().await;
        }
    });
    Ok(())
}

/// Streams `first_page` and any remaining durable pages up to
/// `scope.through_sequence`, verifying contiguous delivery and task lifetime
/// identity across pages. Returns `true` only when every promised durable
/// sequence `(after_sequence, through_sequence]` was delivered cleanly.
async fn replay_durable_suffix(
    state: &CoordinatorState,
    outgoing: &Outgoing,
    cancelled: &CancellationToken,
    scope: &ReplayScope,
    mut page: Vec<TaskEvent>,
) -> bool {
    let Some(through) = scope.through_sequence else {
        return true;
    };
    let Some(mut expected_sequence) = scope
        .after_sequence
        .map_or(Some(0), |seq| seq.checked_add(1))
    else {
        return true;
    };
    if expected_sequence > through {
        return true;
    }
    let Some(through_event_id) = scope.through_event_id else {
        send_error(
            outgoing,
            None,
            ErrorCode::Internal,
            "internal coordinator error",
        )
        .await;
        return false;
    };
    while expected_sequence <= through {
        if page.is_empty() {
            send_error(
                outgoing,
                None,
                ErrorCode::ReplayRequired,
                REPLAY_CHANGED_MESSAGE,
            )
            .await;
            return false;
        }
        let page_len = page.len();
        for event in page {
            if event.sequence != expected_sequence {
                send_error(
                    outgoing,
                    None,
                    ErrorCode::ReplayRequired,
                    REPLAY_CHANGED_MESSAGE,
                )
                .await;
                return false;
            }
            let sent = tokio::select! {
                biased;
                () = cancelled.cancelled() => return false,
                sent = outgoing.send(ServerMessage::TaskEvent { event }) => sent,
            };
            if sent.is_err() {
                return false;
            }
            match expected_sequence.checked_add(1) {
                Some(next) => expected_sequence = next,
                None => return true,
            }
        }
        if expected_sequence > through {
            return true;
        }
        if page_len < REPLAY_PAGE_SIZE {
            send_error(
                outgoing,
                None,
                ErrorCode::ReplayRequired,
                REPLAY_CHANGED_MESSAGE,
            )
            .await;
            return false;
        }
        if cancelled.is_cancelled() {
            return false;
        }
        let fetched = tokio::select! {
            biased;
            () = cancelled.cancelled() => return false,
            fetched = state.store.load_suffix_page(
                scope.task_id,
                scope.principal_id,
                through,
                through_event_id,
                expected_sequence,
                REPLAY_PAGE_SIZE,
            ) => fetched,
        };
        page = match fetched {
            Ok(page) => page,
            Err(error) => {
                send_control_error(outgoing, None, &error).await;
                return false;
            }
        };
    }
    true
}

async fn forward_live_events(
    outgoing: &Outgoing,
    cancelled: &CancellationToken,
    task_id: TaskId,
    through_sequence: Option<u64>,
    live: &mut TaskSubscription,
    live_frames: &mut Option<live_activity::LiveSubscription>,
) {
    loop {
        tokio::select! {
            () = cancelled.cancelled() => return,
            frame = live_activity::next_frame(live_frames) => match frame {
                // Live frames are best effort: a full queue drops a frame,
                // and a receiver that fell behind skips ahead without
                // asking the surface to replay. The surface sees the gap
                // in the frames' sequence.
                Ok(frame) => live_activity::forward(outgoing, task_id, frame),
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => {
                    if let Some(frames) = live_frames.take() {
                        frames.close().await;
                    }
                }
            },
            event = live.recv() => match event {
                Ok(event) if through_sequence.is_none_or(|sequence| event.sequence > sequence) => {
                    // Frames the node published before this record go first.
                    live_activity::forward_waiting(live_frames, outgoing, task_id);
                    let sent = tokio::select! {
                        biased;
                        () = cancelled.cancelled() => return,
                        sent = outgoing.send(ServerMessage::TaskEvent { event }) => sent,
                    };
                    if sent.is_err() {
                        return;
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    send_error(
                        outgoing,
                        None,
                        ErrorCode::ReplayRequired,
                        "surface fell behind; reconnect with its last task sequence",
                    )
                    .await;
                    return;
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    }
}
