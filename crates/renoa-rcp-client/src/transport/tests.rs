use renoa_protocol::{
    CommandId, ExecutionEvent, ExecutionEventId, ExecutionEventKind, ExecutionId, LiveActivity,
};
use renoa_rcp_wire::{TaskEvent, TaskEventId, TaskEventKind, TaskId};
use tokio::sync::mpsc;

use super::{EventQueue, SurfaceEvent};
use crate::ClientError;

fn task_event(task_id: TaskId, sequence: u64) -> TaskEvent {
    TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence,
        kind: TaskEventKind::ExecutionEvent {
            command_id: CommandId::new(),
            event: ExecutionEvent {
                event_id: ExecutionEventId::new(),
                execution_id: ExecutionId::new(),
                sequence,
                recorded_at_ms: 0,
                kind: ExecutionEventKind::ExecutionStarted,
            },
        },
    }
}

#[tokio::test]
async fn event_queue_bounds_durable_overflow_and_drops_excess_live_frames_without_reordering() {
    let task_id = TaskId::new();
    let command_id = CommandId::new();
    let (tx, mut rx) = mpsc::channel(2);
    let mut queue = EventQueue::new(3, 2);

    // Fill the 2-slot channel directly.
    queue.push_task(task_event(task_id, 0), &tx).expect("seq 0");
    queue.push_task(task_event(task_id, 1), &tx).expect("seq 1");
    assert!(queue.is_empty(), "channel absorbed first 2 events directly");

    // Push 3 durable events into overflow plus 5 live frames (cap is 2 live frames):
    // excess live frames must be dropped without eating into the durable budget.
    queue.push_task(task_event(task_id, 2), &tx).expect("seq 2");
    for seq in 0..5u64 {
        queue
            .push_live(
                task_id,
                command_id,
                LiveActivity::TextDelta {
                    sequence: seq,
                    text: format!("delta-{seq}"),
                },
                &tx,
            )
            .expect("live push never fails on cap");
    }
    queue.push_task(task_event(task_id, 3), &tx).expect("seq 3");
    queue.push_task(task_event(task_id, 4), &tx).expect("seq 4");

    // A 4th buffered durable event exceeds max_durable (3) and fails cleanly.
    let overflow = queue
        .push_task(task_event(task_id, 5), &tx)
        .expect_err("durable cap exceeded");
    assert!(
        matches!(overflow, ClientError::Transport(ref msg) if msg.contains("event buffer exceeded"))
    );

    // Drain in order: channel [0, 1], then overflow [2, live 0, live 1, 3, 4], then error.
    let flush = tokio::spawn(async move {
        queue.flush_on_close(&tx, overflow).await;
    });
    let mut seen = Vec::new();
    while let Some(item) = rx.recv().await {
        match item {
            Ok(SurfaceEvent::Task(ev)) => seen.push(format!("task:{}", ev.sequence)),
            Ok(SurfaceEvent::Live {
                activity: LiveActivity::TextDelta { sequence, .. },
                ..
            }) => seen.push(format!("live:{sequence}")),
            Ok(SurfaceEvent::Live { .. }) => seen.push("live:other".to_owned()),
            Err(ClientError::Transport(msg)) => {
                assert!(msg.contains("event buffer exceeded"));
                seen.push("err".to_owned());
            }
            Err(other) => panic!("unexpected error: {other:?}"),
        }
    }
    flush.await.expect("flush completes");
    assert_eq!(
        seen,
        vec![
            "task:0", "task:1", "task:2", "live:0", "live:1", "task:3", "task:4", "err"
        ]
    );
}
