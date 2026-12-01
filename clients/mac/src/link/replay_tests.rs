use renoa_protocol::CommandInput;
use serde_json::json;

use super::*;
use crate::test_events::{executed, said};

#[test]
fn live_frame_before_later_record_preserves_socket_order() {
    let through = Through::default();
    let (updates_tx, mut updates_rx) = mpsc::unbounded_channel();
    let refresh_notices = Notify::new();
    let mut pending = HashMap::new();
    let task_id = TaskId::new();
    let command_id = CommandId::new();
    let (ack, _ready) = oneshot::channel();

    assert!(handle_control(
        ReplayControl::Begin {
            task_id,
            after: None,
            ack,
        },
        &mut pending,
        &through,
        &updates_tx,
        &refresh_notices,
    ));
    assert!(handle_surface_event(
        SurfaceEvent::Task(Box::new(said(
            task_id,
            0,
            CommandInput::from_text("before"),
        ))),
        &mut pending,
        &through,
        &updates_tx,
        &refresh_notices,
        MAX_REPLAY_BATCH,
    ));
    assert!(handle_surface_event(
        SurfaceEvent::Live {
            task_id,
            command_id,
            activity: LiveActivity::TextReset,
        },
        &mut pending,
        &through,
        &updates_tx,
        &refresh_notices,
        MAX_REPLAY_BATCH,
    ));
    assert!(handle_surface_event(
        SurfaceEvent::Task(Box::new(executed(
            task_id,
            1,
            ExecutionEventKind::ToolStarted {
                call_id: "call-1".to_owned(),
                name: "read".to_owned(),
                arguments: json!({}),
                activity: Some("Reading".to_owned()),
            },
        ))),
        &mut pending,
        &through,
        &updates_tx,
        &refresh_notices,
        MAX_REPLAY_BATCH,
    ));
    assert!(handle_control(
        ReplayControl::Attached {
            task_id,
            through_sequence: Some(0),
        },
        &mut pending,
        &through,
        &updates_tx,
        &refresh_notices,
    ));
    assert!(pending.is_empty());

    match updates_rx.try_recv().expect("first batch") {
        Update::Events(events) => {
            assert_eq!(
                events.iter().map(|e| e.sequence).collect::<Vec<_>>(),
                vec![0]
            );
        }
        other => panic!("expected first Events batch, got {other:?}"),
    }
    match updates_rx.try_recv().expect("live reset") {
        Update::Live {
            command_id: got_cmd,
            activity,
            ..
        } => {
            assert_eq!(got_cmd, command_id);
            assert_eq!(activity, LiveActivity::TextReset);
        }
        other => panic!("expected TextReset before later record, got {other:?}"),
    }
    match updates_rx.try_recv().expect("later record") {
        Update::Events(events) => {
            assert_eq!(
                events.iter().map(|e| e.sequence).collect::<Vec<_>>(),
                vec![1]
            );
        }
        other => panic!("expected later Events batch, got {other:?}"),
    }
}

#[test]
fn overflow_chunk_flushes_and_advances_cursor_while_unflushed_tail_does_not() {
    let through = Through::default();
    let (updates_tx, mut updates_rx) = mpsc::unbounded_channel();
    let refresh_notices = Notify::new();
    let mut pending = HashMap::new();
    let task_id = TaskId::new();
    let (ack, _ready) = oneshot::channel();

    assert!(handle_control(
        ReplayControl::Begin {
            task_id,
            after: None,
            ack,
        },
        &mut pending,
        &through,
        &updates_tx,
        &refresh_notices,
    ));
    assert!(handle_control(
        ReplayControl::Attached {
            task_id,
            through_sequence: Some(4),
        },
        &mut pending,
        &through,
        &updates_tx,
        &refresh_notices,
    ));

    for seq in 0..=2 {
        assert!(handle_surface_event(
            SurfaceEvent::Task(Box::new(said(
                task_id,
                seq,
                CommandInput::from_text("chunk"),
            ))),
            &mut pending,
            &through,
            &updates_tx,
            &refresh_notices,
            3,
        ));
    }

    match updates_rx.try_recv().expect("overflow chunk") {
        Update::Events(events) => {
            assert_eq!(
                events.iter().map(|e| e.sequence).collect::<Vec<_>>(),
                vec![0, 1, 2]
            );
        }
        other => panic!("expected overflow chunk, got {other:?}"),
    }
    assert_eq!(
        through
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&task_id)
            .copied(),
        Some(2),
        "delivered overflow chunk advances cursor so reconnect skips 0..=2"
    );

    // Event 3 stays buffered until `through_sequence` (4) arrives; disconnecting here
    // leaves cursor at 2 so reconnect resumes cleanly at after_sequence = Some(2).
    assert!(handle_surface_event(
        SurfaceEvent::Task(Box::new(said(task_id, 3, CommandInput::from_text("tail"),))),
        &mut pending,
        &through,
        &updates_tx,
        &refresh_notices,
        3,
    ));
    assert!(updates_rx.try_recv().is_err());
    assert_eq!(
        through
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&task_id)
            .copied(),
        Some(2),
        "unflushed tail must not advance cursor before replay completes"
    );

    assert!(handle_surface_event(
        SurfaceEvent::Task(Box::new(said(task_id, 4, CommandInput::from_text("done"),))),
        &mut pending,
        &through,
        &updates_tx,
        &refresh_notices,
        3,
    ));
    assert!(pending.is_empty());
    match updates_rx.try_recv().expect("final tail") {
        Update::Events(events) => {
            assert_eq!(
                events.iter().map(|e| e.sequence).collect::<Vec<_>>(),
                vec![3, 4]
            );
        }
        other => panic!("expected final tail batch, got {other:?}"),
    }
    assert_eq!(
        through
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&task_id)
            .copied(),
        Some(4)
    );
}
