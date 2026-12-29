use std::{
    path::Path,
    sync::Arc,
    time::{Duration, SystemTime},
};

use renoa_protocol::{
    CommandEnvelope, CommandId, CommandInput, LiveActivity, PrincipalId, SurfaceRef, TargetRef,
};
use tempfile::TempDir;
use tokio::{sync::mpsc, time::timeout};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    DeviceId, ErrorCode, HostMethod, NodeId, PeerIdentity, ServerMessage, TaskEvent, TaskEventId,
    TaskEventKind, TaskId,
    host_calls::{HOST_CALL_TIMEOUT, HostCallError, HostReply, HostRequest, call, dispatch},
    live_activity::{self, LIVE_BROADCAST_CAPACITY},
    node_messages::serve_host_control,
    wire::{
        OutboundFrame, Outgoing, TASK_BROADCAST_CAPACITY, cleanup_connection, publish_task_event,
    },
};

use super::{Coordinator, NodeConnection, TaskSpec};
use crate::task_attachment::{AttachRequest, attach_surface};

#[tokio::test]
async fn a_lagging_surface_is_told_to_replay() {
    let files = TempDir::new().expect("temporary directory");
    let coordinator =
        Coordinator::open(files.path().join("control.sqlite")).expect("open coordinator");
    let task_id = TaskId::from_uuid(Uuid::from_u128(1));
    let principal_id = PrincipalId::from_uuid(Uuid::from_u128(2));
    let target = TargetRef::new("workspace:lag-test");
    coordinator
        .create_task(TaskSpec {
            task_id,
            principal_id,
            node_id: NodeId::from_uuid(Uuid::from_u128(4)),
            target: target.clone(),
        })
        .await
        .expect("create task");

    let (outgoing, mut responses) = Outgoing::channel(1);
    let cancelled = CancellationToken::new();
    attach_surface(
        Arc::clone(&coordinator.state),
        outgoing,
        cancelled.clone(),
        AttachRequest {
            request_id: 1,
            task_id,
            after_sequence: None,
            principal_id,
            live_activity: false,
        },
    )
    .await
    .expect("attach surface");
    assert_eq!(
        responses.recv().await.map(OutboundFrame::into_message),
        Some(ServerMessage::Attached {
            request_id: 1,
            task_id,
            through_sequence: None,
        })
    );

    let command = CommandEnvelope {
        command_id: CommandId::from_uuid(Uuid::from_u128(5)),
        principal_id,
        surface: SurfaceRef::new("lag-test"),
        target,
        input: CommandInput::Text {
            text: "fill the live buffer".to_owned(),
            context: None,
            author: renoa_protocol::Author::Principal,
            quiet: false,
            steer: false,
            attachments: Vec::new(),
        },
        origin: None,
    };
    // The blocked delivery can hold one queued event and one in-flight event.
    let event_count =
        u64::try_from(TASK_BROADCAST_CAPACITY).expect("broadcast capacity fits in u64") + 3;
    for sequence in 0..event_count {
        publish_task_event(
            &coordinator.state,
            TaskEvent {
                event_id: TaskEventId::from_uuid(Uuid::from_u128(100 + u128::from(sequence))),
                task_id,
                sequence,
                kind: TaskEventKind::CommandSubmitted {
                    command: command.clone(),
                },
            },
        )
        .await;
    }

    loop {
        let response = timeout(Duration::from_secs(1), responses.recv())
            .await
            .expect("coordinator reports a lagging surface")
            .expect("surface response channel remains open");
        match response.into_message() {
            ServerMessage::TaskEvent { .. } => {}
            ServerMessage::Error {
                request_id, code, ..
            } => {
                assert_eq!(request_id, None);
                assert_eq!(code, ErrorCode::ReplayRequired);
                break;
            }
            other => panic!("unexpected surface response: {other:?}"),
        }
    }
    cancelled.cancel();
}

#[tokio::test(start_paused = true)]
async fn a_host_call_the_node_never_answers_times_out_and_its_late_answer_is_dropped() {
    let files = TempDir::new().expect("temporary directory");
    let coordinator =
        Coordinator::open(files.path().join("control.sqlite")).expect("open coordinator");
    let owner = PrincipalId::from_uuid(Uuid::from_u128(2));
    let node_id = NodeId::from_uuid(Uuid::from_u128(4));
    coordinator
        .create_node_enrollment(node_id, owner, SystemTime::now() + Duration::from_mins(1))
        .await
        .expect("record the node's owner");
    let connection_id = Uuid::from_u128(6);
    let (outgoing, mut sent) = Outgoing::channel(1);
    coordinator.state.nodes.lock().await.insert(
        node_id,
        NodeConnection {
            connection_id,
            device_id: DeviceId::from_uuid(Uuid::from_u128(7)),
            outgoing,
            targets: Vec::new(),
            host_control: true,
        },
    );

    let started = tokio::time::Instant::now();
    let outcome = call(
        &coordinator.state,
        owner,
        HostRequest {
            method: HostMethod::Post,
            path: "/v1/host/agents".to_owned(),
            body: None,
        },
    )
    .await;
    assert!(matches!(outcome, Err(HostCallError::TimedOut)));
    assert!(started.elapsed() >= HOST_CALL_TIMEOUT);

    let Some(ServerMessage::HostCall { call_id, .. }) =
        sent.recv().await.map(OutboundFrame::into_message)
    else {
        panic!("the node was sent the call before it timed out");
    };
    let late = HostReply {
        status: 200,
        body: "{}".to_owned(),
    };
    assert!(
        !coordinator
            .state
            .host_calls
            .complete(connection_id, call_id, late),
        "a call that timed out takes no answer"
    );
    assert_eq!(coordinator.state.host_calls.len(), 0);
}

fn connection_of_node(
    connection_id: Uuid,
    host_control: bool,
) -> (NodeConnection, mpsc::Receiver<OutboundFrame>) {
    let (outgoing, sent) = Outgoing::channel(1);
    let connection = NodeConnection {
        connection_id,
        device_id: DeviceId::from_uuid(Uuid::from_u128(7)),
        outgoing,
        targets: Vec::new(),
        host_control,
    };
    (connection, sent)
}

#[tokio::test]
async fn a_connection_a_newer_one_replaced_cannot_mark_the_newer_one_as_serving_host_control() {
    let files = TempDir::new().expect("temporary directory");
    let coordinator =
        Coordinator::open(files.path().join("control.sqlite")).expect("open coordinator");
    let state = &coordinator.state;
    let node_id = NodeId::from_uuid(Uuid::from_u128(4));
    let (replaced, current) = (Uuid::from_u128(6), Uuid::from_u128(8));
    let (connection, _sent) = connection_of_node(current, false);
    state.nodes.lock().await.insert(node_id, connection);

    assert!(!serve_host_control(state, node_id, replaced).await);
    assert!(
        !state.nodes.lock().await[&node_id].host_control,
        "the newer connection never said it serves Host control"
    );
    let unknown = NodeId::from_uuid(Uuid::from_u128(5));
    assert!(!serve_host_control(state, unknown, current).await);

    assert!(serve_host_control(state, node_id, current).await);
    assert!(state.nodes.lock().await[&node_id].host_control);
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_ends_while_a_call_waits_for_the_node_table_ends_that_call() {
    let files = TempDir::new().expect("temporary directory");
    let coordinator =
        Coordinator::open(files.path().join("control.sqlite")).expect("open coordinator");
    let state = Arc::clone(&coordinator.state);
    let owner = PrincipalId::from_uuid(Uuid::from_u128(2));
    let node_id = NodeId::from_uuid(Uuid::from_u128(4));
    let connection_id = Uuid::from_u128(6);
    let (connection, _unread) = connection_of_node(connection_id, true);
    state.nodes.lock().await.insert(node_id, connection);

    // Hold the node table so the call has found nothing yet, let the
    // connection start to end, then release the table to both in the order
    // they asked for it.
    let table = state.nodes.lock().await;
    let calling = tokio::spawn({
        let state = Arc::clone(&state);
        async move {
            let request = HostRequest {
                method: HostMethod::Post,
                path: "/v1/host/agents".to_owned(),
                body: None,
            };
            dispatch(&state, &[node_id], owner, request).await
        }
    });
    tokio::task::yield_now().await;
    let ending = tokio::spawn({
        let state = Arc::clone(&state);
        async move {
            let peer = PeerIdentity::Node { node_id };
            cleanup_connection(&state, &peer, connection_id).await;
        }
    });
    tokio::task::yield_now().await;
    drop(table);

    let outcome = calling.await.expect("call task");
    ending.await.expect("cleanup task");
    assert!(
        matches!(outcome, Err(HostCallError::Disconnected)),
        "a call registered just before its connection ended is ended with it, not left to time out"
    );
    assert_eq!(state.host_calls.len(), 0);
}

/// A task with one live-attached surface whose connection queue holds `queue`
/// messages. The test runtime is single-threaded, so the attachment's loop
/// runs only when the test awaits: whatever the test publishes in between is
/// waiting when the loop next runs.
struct LiveAttachment {
    coordinator: Coordinator,
    _files: TempDir,
    task_id: TaskId,
    node_id: NodeId,
    command: CommandEnvelope,
    responses: mpsc::Receiver<OutboundFrame>,
    cancelled: CancellationToken,
}

impl LiveAttachment {
    async fn start(queue: usize) -> Self {
        let files = TempDir::new().expect("temporary directory");
        let coordinator =
            Coordinator::open(files.path().join("control.sqlite")).expect("open coordinator");
        let task_id = TaskId::from_uuid(Uuid::from_u128(1));
        let principal_id = PrincipalId::from_uuid(Uuid::from_u128(2));
        let node_id = NodeId::from_uuid(Uuid::from_u128(4));
        let target = TargetRef::new("workspace:live-test");
        coordinator
            .create_task(TaskSpec {
                task_id,
                principal_id,
                node_id,
                target: target.clone(),
            })
            .await
            .expect("create task");
        let (outgoing, responses) = Outgoing::channel(queue);
        let cancelled = CancellationToken::new();
        attach_surface(
            Arc::clone(&coordinator.state),
            outgoing,
            cancelled.clone(),
            AttachRequest {
                request_id: 1,
                task_id,
                after_sequence: None,
                principal_id,
                live_activity: true,
            },
        )
        .await
        .expect("attach surface");
        let command = write_command(principal_id, target);
        Self {
            coordinator,
            _files: files,
            task_id,
            node_id,
            command,
            responses,
            cancelled,
        }
    }

    /// The task's node publishes one text frame numbered `sequence`. Publishing
    /// is unconstrained, so the runtime's cooperative budget cannot hand the
    /// thread to the attachment's loop halfway through a burst.
    async fn frame(&self, sequence: u64) {
        tokio::task::unconstrained(live_activity::relay(
            &self.coordinator.state,
            self.node_id,
            self.task_id,
            self.command.command_id,
            LiveActivity::TextDelta {
                sequence,
                text: "x".to_owned(),
            },
        ))
        .await;
    }

    /// The coordinator publishes one journal record.
    async fn record(&self, sequence: u64) {
        tokio::task::unconstrained(publish_task_event(
            &self.coordinator.state,
            TaskEvent {
                event_id: TaskEventId::from_uuid(Uuid::from_u128(100 + u128::from(sequence))),
                task_id: self.task_id,
                sequence,
                kind: TaskEventKind::CommandSubmitted {
                    command: self.command.clone(),
                },
            },
        ))
        .await;
    }

    async fn received(&mut self) -> ServerMessage {
        timeout(Duration::from_secs(1), self.responses.recv())
            .await
            .expect("the attachment delivers what it holds")
            .expect("surface response channel remains open")
            .into_message()
    }
}

fn delta_sequence(message: &ServerMessage) -> u64 {
    match message {
        ServerMessage::LiveActivity {
            activity: LiveActivity::TextDelta { sequence, .. },
            ..
        } => *sequence,
        other => panic!("expected a text frame, received {other:?}"),
    }
}

#[tokio::test]
async fn a_live_buffer_overrun_skips_frames_and_never_asks_the_surface_to_replay() {
    let mut attachment = LiveAttachment::start(1024).await;
    assert!(matches!(
        attachment.received().await,
        ServerMessage::Attached { .. }
    ));
    let overrun = u64::try_from(LIVE_BROADCAST_CAPACITY).expect("capacity fits in u64") + 44;
    // The loop finds the overrun either through its frame branch or through
    // the frames it forwards ahead of a record. Which one it polls first is
    // random, so every round that does not find it the same way is another
    // chance for a wrong answer to show.
    for round in 0..24 {
        for sequence in 0..overrun {
            attachment.frame(round * 1000 + sequence).await;
        }
        attachment.record(round).await;

        let mut first_frame = None;
        loop {
            match attachment.received().await {
                frame @ ServerMessage::LiveActivity { .. } => {
                    if first_frame.is_none() {
                        first_frame = Some(delta_sequence(&frame));
                    }
                }
                ServerMessage::TaskEvent { .. } => break,
                other => panic!("round {round}: a frame overrun produced {other:?}"),
            }
        }
        assert_eq!(
            first_frame,
            Some(round * 1000 + 44),
            "round {round}: the oldest frames were skipped, so the live buffer overran"
        );
    }
    attachment.cancelled.cancel();
}

#[tokio::test]
async fn a_surface_that_stops_reading_holds_at_most_one_queue_of_frames() {
    // The queue holds the attachment's answer and three frames.
    let mut attachment = LiveAttachment::start(4).await;
    for sequence in 0..50 {
        attachment.frame(sequence).await;
    }
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    attachment.record(0).await;

    assert!(matches!(
        attachment.received().await,
        ServerMessage::Attached { .. }
    ));
    let mut frames = Vec::new();
    loop {
        match attachment.received().await {
            frame @ ServerMessage::LiveActivity { .. } => frames.push(delta_sequence(&frame)),
            ServerMessage::TaskEvent { .. } => break,
            other => panic!("unexpected surface response: {other:?}"),
        }
    }
    assert_eq!(
        frames,
        vec![0, 1, 2],
        "a full queue drops frames; none waits behind the surface"
    );
    attachment.cancelled.cancel();
}

#[tokio::test]
async fn a_frame_published_before_a_record_reaches_the_surface_before_it() {
    let mut attachment = LiveAttachment::start(64).await;
    assert!(matches!(
        attachment.received().await,
        ServerMessage::Attached { .. }
    ));
    // Each round leaves a frame and the record published after it waiting
    // together, so the attachment's loop finds both ready.
    for round in 0..64 {
        attachment.frame(round).await;
        attachment.record(round).await;

        assert_eq!(delta_sequence(&attachment.received().await), round);
        assert!(
            matches!(
                attachment.received().await,
                ServerMessage::TaskEvent { event } if event.sequence == round
            ),
            "round {round}: the record overtook the frame published before it"
        );
    }
    attachment.cancelled.cancel();
}

/// The node publishes a frame and then commits a record while a surface is
/// attaching, between its journal subscription and its frame subscription.
/// Whether the attachment replays that record or forwards it live, the frame
/// must not reach the surface after it. The runtime has one SQLite worker:
/// holding the live channels stops the attachment once it has subscribed to
/// the journal, and occupying the worker keeps any suffix read it has not
/// finished from running until the frame and the record are out.
#[test]
fn a_frame_published_before_a_replayed_record_never_follows_it() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .expect("test runtime");
    runtime.block_on(async {
        let files = TempDir::new().expect("temporary directory");
        let database = files.path().join("control.sqlite");
        let coordinator = Coordinator::open(&database).expect("open coordinator");
        let task_id = TaskId::from_uuid(Uuid::from_u128(1));
        let principal_id = PrincipalId::from_uuid(Uuid::from_u128(2));
        let node_id = NodeId::from_uuid(Uuid::from_u128(4));
        let target = TargetRef::new("workspace:replay-test");
        coordinator
            .create_task(TaskSpec {
                task_id,
                principal_id,
                node_id,
                target: target.clone(),
            })
            .await
            .expect("create task");
        let command = write_command(principal_id, target);
        let (outgoing, mut responses) = Outgoing::channel(64);
        let cancelled = CancellationToken::new();

        let live_channels = coordinator.state.live_channels.lock().await;
        let attachment = tokio::spawn(attach_surface(
            Arc::clone(&coordinator.state),
            outgoing,
            cancelled.clone(),
            AttachRequest {
                request_id: 1,
                task_id,
                after_sequence: None,
                principal_id,
                live_activity: true,
            },
        ));
        wait_for_map_key(&coordinator.state.task_senders, task_id).await;
        // The attachment waits for the live channels; take the worker first.
        let (release, released) = std::sync::mpsc::channel::<()>();
        let worker = tokio::task::spawn_blocking(move || released.recv());
        drop(live_channels);
        wait_for_map_key(&coordinator.state.live_channels, task_id).await;

        // The node's order: the frame, then the record that commits after it.
        live_activity::relay(
            &coordinator.state,
            node_id,
            task_id,
            command.command_id,
            LiveActivity::TextDelta {
                sequence: 0,
                text: "Hel".to_owned(),
            },
        )
        .await;
        let record = commit_record(&database, task_id, &command);
        publish_task_event(&coordinator.state, record).await;
        release.send(()).expect("release the worker");
        worker
            .await
            .expect("worker")
            .expect("the worker was released");
        attachment
            .await
            .expect("attachment")
            .expect("attach surface");
        // A later record ends the delivery: a frame still waiting for the
        // attachment goes out before it, so a late frame cannot hide.
        publish_task_event(
            &coordinator.state,
            TaskEvent {
                event_id: TaskEventId::from_uuid(Uuid::from_u128(101)),
                task_id,
                sequence: 1,
                kind: TaskEventKind::CommandSubmitted { command },
            },
        )
        .await;

        let delivered = deliveries_before_the_second_record(&mut responses).await;
        let record = delivered
            .iter()
            .position(|delivery| *delivery == "record")
            .expect("the record is delivered");
        assert!(
            !delivered[record..].contains(&"frame"),
            "the frame published before the record arrived after it: {delivered:?}"
        );
        cancelled.cancel();
    });
}

async fn wait_for_map_key<V>(
    map: &tokio::sync::Mutex<std::collections::HashMap<TaskId, V>>,
    task_id: TaskId,
) {
    while !map.lock().await.contains_key(&task_id) {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

fn write_command(principal_id: PrincipalId, target: TargetRef) -> CommandEnvelope {
    CommandEnvelope {
        command_id: CommandId::from_uuid(Uuid::from_u128(5)),
        principal_id,
        surface: SurfaceRef::new("live-test"),
        target,
        input: CommandInput::Text {
            text: "write something".to_owned(),
            context: None,
            author: renoa_protocol::Author::Principal,
            quiet: false,
            steer: false,
            attachments: Vec::new(),
        },
        origin: None,
    }
}

/// Commits `command`'s submission as the task's next record through the
/// store's own append, without the store's SQLite worker.
fn commit_record(database: &Path, task_id: TaskId, command: &CommandEnvelope) -> TaskEvent {
    let mut connection = crate::control_schema::open_connection(database).expect("open the store");
    let transaction = connection.transaction().expect("begin");
    let record = crate::event_store::append_event(
        &transaction,
        task_id,
        "replay-test",
        &TaskEventKind::CommandSubmitted {
            command: command.clone(),
        },
    )
    .expect("append the record");
    transaction.commit().expect("commit the record");
    record
}

/// What a surface received after `Attached`, in order, up to the record
/// numbered 1.
async fn deliveries_before_the_second_record(
    responses: &mut mpsc::Receiver<OutboundFrame>,
) -> Vec<&'static str> {
    let mut next = async || {
        timeout(Duration::from_secs(1), responses.recv())
            .await
            .expect("the attachment delivers what it holds")
            .expect("surface response channel remains open")
            .into_message()
    };
    assert!(matches!(next().await, ServerMessage::Attached { .. }));
    let mut delivered = Vec::new();
    loop {
        match next().await {
            ServerMessage::LiveActivity { .. } => delivered.push("frame"),
            ServerMessage::TaskEvent { event } if event.sequence == 0 => delivered.push("record"),
            ServerMessage::TaskEvent { .. } => return delivered,
            other => panic!("unexpected surface response: {other:?}"),
        }
    }
}

async fn seed_task_with_terminal(
    coordinator: &Coordinator,
    principal: PrincipalId,
    node_id: NodeId,
    target: &TargetRef,
    terminal: Option<renoa_protocol::ExecutionTerminal>,
) -> (TaskId, CommandId, Vec<renoa_protocol::ExecutionEvent>) {
    use crate::agent_replies::Replier;
    use renoa_protocol::{ExecutionEvent, ExecutionEventId, ExecutionEventKind, ExecutionId};

    let task_id = TaskId::new();
    coordinator
        .create_task(TaskSpec {
            task_id,
            principal_id: principal,
            node_id,
            target: target.clone(),
        })
        .await
        .expect("create task");
    let command_id = CommandId::new();
    coordinator
        .state
        .store
        .admit_command(
            task_id,
            principal,
            SurfaceRef::new("test"),
            command_id,
            CommandInput::from_text("go"),
            true,
        )
        .await
        .expect("admit");
    let exec_id = ExecutionId::new();
    let mut events = vec![ExecutionEvent {
        event_id: ExecutionEventId::new(),
        execution_id: exec_id,
        sequence: 0,
        recorded_at_ms: 1,
        kind: ExecutionEventKind::ExecutionStarted,
    }];
    if let Some(term) = terminal {
        events.push(ExecutionEvent {
            event_id: ExecutionEventId::new(),
            execution_id: exec_id,
            sequence: 1,
            recorded_at_ms: 2,
            kind: ExecutionEventKind::ExecutionTerminated { terminal: term },
        });
    }
    coordinator
        .state
        .store
        .append_execution_events(task_id, command_id, events.clone(), Replier::default())
        .await
        .expect("append");
    (task_id, command_id, events)
}

fn assert_list_tasks_query_plan_uses_indexes(conn: &rusqlite::Connection, principal: PrincipalId) {
    let mut plan_stmt = conn
        .prepare(
            "EXPLAIN QUERY PLAN
             SELECT t.task_id, t.target_json, t.next_sequence,
                    (SELECT CASE
                         WHEN settled = 0 THEN 'working'
                         WHEN terminal_status IS NOT NULL THEN terminal_status
                         ELSE 'missing'
                     END
                     FROM command_states
                     WHERE task_id = t.task_id
                     ORDER BY ordinal DESC LIMIT 1)
             FROM tasks t WHERE t.principal_id = ?1 ORDER BY t.task_id",
        )
        .expect("explain");
    let plan: Vec<String> = plan_stmt
        .query_map([principal.to_string()], |row| row.get::<_, String>(3))
        .expect("plan rows")
        .map(|row| row.expect("detail"))
        .collect();
    let plan_text = plan.join("\n");
    assert!(
        plan_text.contains("USING INDEX tasks_principal"),
        "expected tasks_principal index in plan:\n{plan_text}"
    );
    assert!(
        plan_text.contains("USING INDEX commands_task")
            || plan_text.contains("USING COVERING INDEX commands_task"),
        "expected commands_task index in plan:\n{plan_text}"
    );
    assert!(
        !plan_text.contains("SCAN tasks") && !plan_text.contains("SCAN commands"),
        "ListTasks must not full-scan tasks or commands:\n{plan_text}"
    );
}

fn rewind_to_schema_18(path: &Path) {
    crate::control_schema::open_connection(path)
        .expect("open raw")
        .execute_batch(
            "DROP VIEW command_states;
             ALTER TABLE execution_event_streams DROP COLUMN terminal_status;
             CREATE VIEW command_states AS
                 SELECT commands.rowid AS ordinal,
                        commands.command_id AS command_id,
                        commands.task_id AS task_id,
                        COALESCE(execution_event_streams.terminal, 0) AS settled
                 FROM commands
                 LEFT JOIN execution_event_streams USING (command_id);
             DROP INDEX tasks_principal;
             DROP INDEX commands_task;
             CREATE INDEX task_events_task_sequence ON task_events(task_id, sequence);
             PRAGMA user_version = 18;",
        )
        .expect("rewind to schema 18");
}

#[tokio::test]
async fn schema_18_migration_backfills_terminal_status_and_indexes_list_tasks() {
    use crate::{TaskStatus, agent_replies::Replier};
    use renoa_protocol::ExecutionTerminal;

    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("control.sqlite");
    let coordinator = Coordinator::open(&path).expect("open coordinator");
    let principal = PrincipalId::new();
    let node_id = NodeId::new();
    let target = TargetRef::new("agent:schema19");

    let (t_completed, _, _) = seed_task_with_terminal(
        &coordinator,
        principal,
        node_id,
        &target,
        Some(ExecutionTerminal::Completed),
    )
    .await;
    let (t_cancelled, _, _) = seed_task_with_terminal(
        &coordinator,
        principal,
        node_id,
        &target,
        Some(ExecutionTerminal::Cancelled {
            reason: "stop".to_owned(),
        }),
    )
    .await;
    let (t_failed, failed_cmd, failed_events) = seed_task_with_terminal(
        &coordinator,
        principal,
        node_id,
        &target,
        Some(ExecutionTerminal::Failed {
            error: "boom".to_owned(),
        }),
    )
    .await;
    let (t_working, _, _) =
        seed_task_with_terminal(&coordinator, principal, node_id, &target, None).await;
    drop(coordinator);

    rewind_to_schema_18(&path);

    let reopened = Coordinator::open(&path).expect("migrate schema 18 -> 19");
    let conn = crate::control_schema::open_connection(&path).expect("inspect");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, 20);
    let redundant_exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'task_events_task_sequence')",
            [],
            |row| row.get(0),
        )
        .expect("check dropped index");
    assert!(!redundant_exists, "redundant index must be dropped");
    assert_list_tasks_query_plan_uses_indexes(&conn, principal);

    let listed = reopened
        .state
        .store
        .list_tasks(principal)
        .await
        .expect("list_tasks after migration");
    let status_of = |id: TaskId| {
        listed
            .iter()
            .find(|summary| summary.task_id == id)
            .expect("task present")
            .status
    };
    assert_eq!(status_of(t_completed), TaskStatus::Idle);
    assert_eq!(status_of(t_cancelled), TaskStatus::Idle);
    assert_eq!(status_of(t_failed), TaskStatus::Failed);
    assert_eq!(status_of(t_working), TaskStatus::Working);

    // Idempotent retry of a terminal batch must preserve terminal_status.
    reopened
        .state
        .store
        .append_execution_events(t_failed, failed_cmd, failed_events, Replier::default())
        .await
        .expect("idempotent retry of terminal batch");
    let retried_status = reopened
        .state
        .store
        .list_tasks(principal)
        .await
        .expect("list_tasks after retry")
        .into_iter()
        .find(|summary| summary.task_id == t_failed)
        .expect("failed task")
        .status;
    assert_eq!(retried_status, TaskStatus::Failed);
}

#[tokio::test]
async fn node_activation_enqueues_more_than_128_pending_without_blocking_lifecycle() {
    use crate::session_registry::{DeviceLogin, activate_device};

    let dir = TempDir::new().expect("tempdir");
    let coordinator = Coordinator::open(dir.path().join("control.sqlite")).expect("open");
    let principal = PrincipalId::new();
    let node_id = NodeId::new();
    let target = TargetRef::new("agent:burst");
    let token = coordinator
        .create_enrollment(
            PeerIdentity::Node { node_id },
            SystemTime::now() + Duration::from_secs(300),
        )
        .await
        .expect("enroll");
    let creds = coordinator
        .state
        .store
        .claim_enrollment(token)
        .await
        .expect("claim");
    let device = coordinator
        .state
        .store
        .authenticate_device(creds)
        .await
        .expect("authenticate");
    let task_id = TaskId::new();
    coordinator
        .create_task(TaskSpec {
            task_id,
            principal_id: principal,
            node_id,
            target,
        })
        .await
        .expect("create task");
    let mut cmd_ids = Vec::new();
    for i in 0..160usize {
        let cmd_id = CommandId::new();
        coordinator
            .state
            .store
            .admit_command(
                task_id,
                principal,
                SurfaceRef::new("test"),
                cmd_id,
                CommandInput::from_text(format!("cmd-{i}")),
                true,
            )
            .await
            .expect("admit pending");
        cmd_ids.push(cmd_id);
    }
    coordinator
        .state
        .store
        .admit_stop(task_id, cmd_ids[0])
        .await
        .expect("admit stop");

    // Capacity 1 channel with NOBODY reading from `rx`: if `activate_device`
    // awaited per-item channel sends under `connection_lifecycle`, it would
    // deadlock immediately after the first message!
    let (outgoing, mut rx) = Outgoing::channel(1);
    let cancelled = CancellationToken::new();
    let login = DeviceLogin {
        device_id: device.device_id,
        credential_hash: device.credential_hash,
    };
    let activated = timeout(
        Duration::from_millis(500),
        activate_device(
            &coordinator.state,
            &login,
            &device.peer,
            Uuid::new_v4(),
            &outgoing,
            &cancelled,
        ),
    )
    .await
    .expect("activate_device must not block on unread outbound channel");
    assert!(activated);
    assert!(
        coordinator.state.connection_lifecycle.try_lock().is_ok(),
        "connection_lifecycle must be released immediately after activation"
    );

    let Some(OutboundFrame::Batch(frames)) = rx.recv().await else {
        panic!("expected one OutboundFrame::Batch");
    };
    assert_eq!(frames.len(), 1 + 160 + 1);
    assert!(matches!(frames[0], ServerMessage::Authenticated { .. }));
    for (idx, frame) in frames[1..=160].iter().enumerate() {
        assert!(
            matches!(frame, ServerMessage::Execute { command, .. } if command.command_id == cmd_ids[idx]),
            "pending execution {idx} must preserve exact order"
        );
    }
    assert!(
        matches!(&frames[161], ServerMessage::Stop { command_id, .. } if *command_id == cmd_ids[0]),
        "pending stop must follow all pending executions"
    );
}

async fn seed_replay_task(
    coordinator: &Coordinator,
    spec: TaskSpec,
    event_count: u64,
    label: &str,
    settled: bool,
) {
    use crate::agent_replies::Replier;
    use renoa_protocol::{
        ExecutionEvent, ExecutionEventId, ExecutionEventKind, ExecutionId, ExecutionTerminal,
    };

    let task_id = spec.task_id;
    let principal = spec.principal_id;
    coordinator.create_task(spec).await.expect("create task");
    let cmd_id = CommandId::new();
    coordinator
        .state
        .store
        .admit_command(
            task_id,
            principal,
            SurfaceRef::new("test"),
            cmd_id,
            CommandInput::from_text(format!("{label}-prompt")),
            true,
        )
        .await
        .expect("admit");
    let exec_id = ExecutionId::new();
    let mut events = vec![ExecutionEvent {
        event_id: ExecutionEventId::new(),
        execution_id: exec_id,
        sequence: 0,
        recorded_at_ms: 1,
        kind: ExecutionEventKind::ExecutionStarted,
    }];
    let last_mid = if settled {
        event_count - 1
    } else {
        event_count
    };
    for seq in 1..last_mid {
        events.push(ExecutionEvent {
            event_id: ExecutionEventId::new(),
            execution_id: exec_id,
            sequence: seq,
            recorded_at_ms: 1 + seq.cast_signed(),
            kind: ExecutionEventKind::AssistantMessage {
                text: format!("{label}-{seq}"),
                note: false,
            },
        });
    }
    if settled {
        events.push(ExecutionEvent {
            event_id: ExecutionEventId::new(),
            execution_id: exec_id,
            sequence: last_mid,
            recorded_at_ms: 1 + last_mid.cast_signed(),
            kind: ExecutionEventKind::ExecutionTerminated {
                terminal: ExecutionTerminal::Completed,
            },
        });
    }
    coordinator
        .state
        .store
        .append_execution_events(task_id, cmd_id, events, Replier::default())
        .await
        .expect("append execution events");
}

async fn wait_channels_pruned(coordinator: &Coordinator) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
    loop {
        let task_len = coordinator.state.task_senders.lock().await.len();
        let live_len = coordinator.state.live_channels.lock().await.len();
        if task_len == 0 && live_len == 0 {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "channels were not pruned on detach: task_senders={task_len} live_channels={live_len}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn attach_streams_large_suffix_asynchronously_and_prunes_channels_on_detach() {
    let dir = TempDir::new().expect("tempdir");
    let coordinator = Coordinator::open(dir.path().join("control.sqlite")).expect("open");
    let principal = PrincipalId::new();
    let node_id = NodeId::new();
    let target = TargetRef::new("agent:replay");
    let task_id = TaskId::new();
    seed_replay_task(
        &coordinator,
        TaskSpec {
            task_id,
            principal_id: principal,
            node_id,
            target: target.clone(),
        },
        300,
        "msg",
        false,
    )
    .await;

    // Publishing to an unattached task must not allocate a broadcast channel.
    assert_eq!(
        coordinator.state.task_senders.lock().await.len(),
        0,
        "unattached publish must not retain task_senders"
    );

    // Channel capacity 2 with nobody draining yet: attach_surface must return
    // immediately after queueing Attached (zero head-of-line blocking!).
    let (outgoing, mut responses) = Outgoing::channel(2);
    let cancelled = CancellationToken::new();
    timeout(
        Duration::from_millis(500),
        attach_surface(
            Arc::clone(&coordinator.state),
            outgoing,
            cancelled.clone(),
            AttachRequest {
                request_id: 7,
                task_id,
                after_sequence: None,
                principal_id: principal,
                live_activity: true,
            },
        ),
    )
    .await
    .expect("attach_surface must not block waiting for 301 replay frames to drain")
    .expect("attach succeeds");

    let first = responses.recv().await.expect("attached").into_message();
    assert_eq!(
        first,
        ServerMessage::Attached {
            request_id: 7,
            task_id,
            through_sequence: Some(300),
        }
    );
    for expected_seq in 0..=300u64 {
        let msg = timeout(Duration::from_secs(2), responses.recv())
            .await
            .expect("replay frame arrives")
            .expect("channel open")
            .into_message();
        match msg {
            ServerMessage::TaskEvent { event } => assert_eq!(event.sequence, expected_seq),
            other => panic!("expected TaskEvent seq {expected_seq}, got {other:?}"),
        }
    }

    // Live event 301 arrives seamlessly after chunked replay finishes.
    let live_event = TaskEvent {
        event_id: TaskEventId::new(),
        task_id,
        sequence: 301,
        kind: TaskEventKind::CommandSubmitted {
            command: write_command(principal, target),
        },
    };
    publish_task_event(&coordinator.state, live_event).await;
    let live_msg = timeout(Duration::from_secs(1), responses.recv())
        .await
        .expect("live event arrives")
        .expect("channel open")
        .into_message();
    assert!(matches!(
        live_msg,
        ServerMessage::TaskEvent { event } if event.sequence == 301
    ));

    cancelled.cancel();
    wait_channels_pruned(&coordinator).await;
}

#[tokio::test]
async fn attach_replay_blocks_cross_principal_recreation_and_mid_replay_deletion() {
    let dir = TempDir::new().expect("tempdir");
    let coordinator = Coordinator::open(dir.path().join("control.sqlite")).expect("open");
    let principal_a = PrincipalId::new();
    let principal_b = PrincipalId::new();
    let node_id = NodeId::new();
    let target = TargetRef::new("agent:isolated");
    let task_id = TaskId::new();
    // 200 execution events + 1 CommandSubmitted = sequences 0..=200 (> 128 page size).
    seed_replay_task(
        &coordinator,
        TaskSpec {
            task_id,
            principal_id: principal_a,
            node_id,
            target: target.clone(),
        },
        200,
        "secret-a",
        true,
    )
    .await;

    // Attach Principal A with a tiny 2-slot queue and pause BEFORE draining
    // page 1 so page 2 has not been fetched yet.
    let (outgoing, mut responses) = Outgoing::channel(2);
    let cancelled = CancellationToken::new();
    attach_surface(
        Arc::clone(&coordinator.state),
        outgoing,
        cancelled.clone(),
        AttachRequest {
            request_id: 1,
            task_id,
            after_sequence: None,
            principal_id: principal_a,
            live_activity: false,
        },
    )
    .await
    .expect("attach A");

    // Principal A deletes the settled task, and Principal B creates a new task
    // reusing the same task_id with Principal B's private events.
    crate::task_deletion::delete_task(&coordinator.state, principal_a, task_id)
        .await
        .expect("delete A's task");
    seed_replay_task(
        &coordinator,
        TaskSpec {
            task_id,
            principal_id: principal_b,
            node_id,
            target,
        },
        200,
        "secret-b",
        true,
    )
    .await;

    // Drain Principal A's channel: page 1 (0..=127) came from A's snapshot,
    // then page 2 MUST fail with NotFound and NEVER emit any secret-b event!
    let mut saw_error = false;
    while let Some(frame) = timeout(Duration::from_secs(2), responses.recv())
        .await
        .expect("response arrives")
    {
        match frame.into_message() {
            ServerMessage::Attached { .. } => {}
            ServerMessage::TaskEvent { event } => {
                let json = serde_json::to_string(&event).expect("json");
                assert!(
                    !json.contains("secret-b"),
                    "Principal A received Principal B's private event: {json}"
                );
                assert!(
                    event.sequence < 128,
                    "replay must stop after page 1 once task lifetime changed"
                );
            }
            ServerMessage::Error {
                request_id: None,
                code,
                ..
            } => {
                assert_eq!(code, ErrorCode::NotFound);
                saw_error = true;
                break;
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }
    assert!(
        saw_error,
        "mid-replay deletion/recreation must report NotFound, never truncate or leak"
    );
    wait_channels_pruned(&coordinator).await;
}

#[tokio::test]
async fn host_call_dispatch_pre_serializes_once_and_rejects_oversized_payloads() {
    let dir = TempDir::new().expect("tempdir");
    let coordinator = Coordinator::open(dir.path().join("control.sqlite")).expect("open");
    let owner = PrincipalId::new();
    let node_id = NodeId::new();
    let connection_id = Uuid::new_v4();
    let (connection, mut sent) = connection_of_node(connection_id, true);
    coordinator
        .state
        .nodes
        .lock()
        .await
        .insert(node_id, connection);

    // Oversized body fails before touching the node channel.
    let too_big = dispatch(
        &coordinator.state,
        &[node_id],
        owner,
        HostRequest {
            method: HostMethod::Post,
            path: "/v1/host/upload".to_owned(),
            body: Some("x".repeat(crate::MAX_APPLICATION_MESSAGE_BYTES)),
        },
    )
    .await;
    assert!(matches!(too_big, Err(HostCallError::TooLarge)));
    assert!(sent.try_recv().is_err());

    // Fitting body enqueues OutboundFrame::PreSerialized with valid wire JSON.
    let state = Arc::clone(&coordinator.state);
    let calling = tokio::spawn(async move {
        dispatch(
            &state,
            &[node_id],
            owner,
            HostRequest {
                method: HostMethod::Post,
                path: "/v1/host/ping".to_owned(),
                body: Some("{\"ok\":true}".to_owned()),
            },
        )
        .await
    });
    let frame = timeout(Duration::from_secs(1), sent.recv())
        .await
        .expect("frame sent")
        .expect("channel open");
    let OutboundFrame::PreSerialized(json) = frame else {
        panic!("expected HostCall to be pre-serialized once, got {frame:?}");
    };
    let ServerMessage::HostCall {
        call_id,
        path,
        body,
        ..
    } = serde_json::from_str(&json).expect("valid wire JSON")
    else {
        panic!("expected ServerMessage::HostCall");
    };
    assert_eq!(path, "/v1/host/ping");
    assert_eq!(body.as_deref(), Some("{\"ok\":true}"));
    assert!(coordinator.state.host_calls.complete(
        connection_id,
        call_id,
        HostReply {
            status: 200,
            body: "pong".to_owned(),
        },
    ));
    let Ok(reply) = calling.await.expect("join") else {
        panic!("expected HostCall reply");
    };
    assert_eq!(reply.status, 200);
    assert_eq!(reply.body, "pong");
}
