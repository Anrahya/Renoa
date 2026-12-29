use std::path::PathBuf;

use futures_util::StreamExt as _;
use renoa_protocol::{
    CommandInput, ExecutionEvent, ExecutionEventId, ExecutionEventKind, ExecutionId, LiveActivity,
    PrincipalId, SurfaceRef, TargetRef,
};
use renoa_rcp_wire::MAX_APPLICATION_MESSAGE_BYTES;
use tokio::{net::TcpListener, sync::mpsc, time::timeout};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

use super::{publication::publication_batch, *};
use crate::node_store::{NodeStore, TargetBinding};

/// A coordinator that records what a node sends it, and the node's socket.
async fn recording_coordinator() -> (Socket, mpsc::UnboundedReceiver<ClientMessage>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let (record, received) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept the node");
        let mut server = tokio_tungstenite::accept_async(stream)
            .await
            .expect("handshake");
        while let Some(Ok(Message::Text(json))) = server.next().await {
            let message = serde_json::from_str(&json).expect("a client message");
            let _ = record.send(message);
        }
    });
    let (socket, _) = tokio_tungstenite::connect_async(format!("ws://{address}"))
        .await
        .expect("connect");
    (socket, received)
}

#[tokio::test]
async fn a_frame_queued_before_a_record_is_read_reaches_the_coordinator_before_it() {
    let (mut socket, mut received) = recording_coordinator().await;
    let files = tempfile::tempdir().expect("temporary directory");
    let store = NodeStore::open(files.path().join("node.sqlite")).expect("open node ledger");
    let task_id = TaskId::new();
    let command_id = CommandId::new();
    let command = CommandEnvelope {
        command_id,
        principal_id: PrincipalId::new(),
        surface: SurfaceRef::new("phone"),
        target: TargetRef::new("agent:alpha"),
        input: CommandInput::Text {
            text: "write".to_owned(),
            context: None,
            author: renoa_protocol::Author::Principal,
            quiet: false,
            steer: false,
            attachments: Vec::new(),
        },
        origin: None,
    };
    let binding = TargetBinding {
        target: "agent:alpha".to_owned(),
        agent_id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        workspace: PathBuf::from("/srv/renoa/alpha"),
    };
    let record = store
        .admit(task_id, command, binding)
        .await
        .expect("admit the command");
    let mut publications = HashMap::new();
    publications.insert(
        command_id,
        Publication {
            record,
            admission_in_flight: false,
            event_in_flight: None,
        },
    );
    // The frame is queued while the loop is busy elsewhere, then the record
    // is read.
    let (live_frames, mut live) = tokio::sync::broadcast::channel(8);
    live_frames
        .send(LiveFrame {
            task_id,
            command_id,
            activity: LiveActivity::TextDelta {
                sequence: 0,
                text: "Hel".to_owned(),
            },
        })
        .expect("queue the frame");

    send_pending(&mut socket, &store, &mut live, &mut publications)
        .await
        .expect("send what is pending");

    let mut kinds = Vec::new();
    while kinds.len() < 3 {
        let message = timeout(Duration::from_secs(5), received.recv())
            .await
            .expect("the node sent the frame and the record")
            .expect("the coordinator stayed connected");
        kinds.push(match message {
            ClientMessage::AcknowledgeExecution { .. } => "acknowledgement",
            ClientMessage::PublishLiveActivity { .. } => "frame",
            ClientMessage::PublishExecutionEvents { .. } => "records",
            other => panic!("the node sent {other:?}"),
        });
    }
    assert_eq!(kinds, ["acknowledgement", "frame", "records"]);
}

#[test]
fn publication_batches_stop_before_the_websocket_limit() {
    let task_id = TaskId::new();
    let command_id = CommandId::new();
    let execution_id = ExecutionId::from_uuid(Uuid::new_v4());
    let events = vec![
        event(execution_id, 0, ExecutionEventKind::ExecutionStarted),
        event(
            execution_id,
            1,
            ExecutionEventKind::AssistantMessage {
                text: "a".repeat(600_000),
                note: false,
            },
        ),
        event(
            execution_id,
            2,
            ExecutionEventKind::AssistantMessage {
                text: "b".repeat(600_000),
                note: false,
            },
        ),
    ];

    let batch = publication_batch(task_id, command_id, events).expect("build batch");

    assert_eq!(batch.len(), 2);
    let encoded = serde_json::to_vec(&ClientMessage::PublishExecutionEvents {
        task_id,
        command_id,
        events: batch,
    })
    .expect("encode batch");
    assert!(encoded.len() <= MAX_APPLICATION_MESSAGE_BYTES);
}

#[test]
fn one_oversized_execution_event_fails_explicitly() {
    let event = event(
        ExecutionId::from_uuid(Uuid::new_v4()),
        1,
        ExecutionEventKind::AssistantMessage {
            text: "x".repeat(MAX_APPLICATION_MESSAGE_BYTES),
            note: false,
        },
    );

    let error = publication_batch(TaskId::new(), CommandId::new(), vec![event])
        .expect_err("oversized event must fail");

    assert!(matches!(error, NodeError::Protocol(_)));
}

fn event(execution_id: ExecutionId, sequence: u64, kind: ExecutionEventKind) -> ExecutionEvent {
    ExecutionEvent {
        event_id: ExecutionEventId::new(),
        execution_id,
        sequence,
        recorded_at_ms: 1,
        kind,
    }
}

#[test]
fn incremental_publication_batch_matches_exact_wire_byte_boundary() {
    let task_id = TaskId::new();
    let command_id = CommandId::new();
    let execution_id = ExecutionId::from_uuid(Uuid::new_v4());

    // Empty input stays empty.
    assert!(
        publication_batch(task_id, command_id, Vec::new())
            .expect("empty batch")
            .is_empty()
    );

    // Multi-event batch with quotes and multi-byte UTF-8: verify exact byte
    // agreement between incremental sizing and full serde_json::to_vec.
    let first = event(
        execution_id,
        0,
        ExecutionEventKind::AssistantMessage {
            text: "héllo \"world\" 😀".to_owned(),
            note: false,
        },
    );
    let empty_second = event(
        execution_id,
        1,
        ExecutionEventKind::AssistantMessage {
            text: String::new(),
            note: false,
        },
    );
    let two_len = serde_json::to_vec(&ClientMessage::PublishExecutionEvents {
        task_id,
        command_id,
        events: vec![first.clone(), empty_second],
    })
    .expect("encode")
    .len();
    let remaining_for_exact_fit = MAX_APPLICATION_MESSAGE_BYTES - two_len;

    // Case 1: second event lands on EXACTLY MAX_APPLICATION_MESSAGE_BYTES -> both fit!
    let exact_second = event(
        execution_id,
        1,
        ExecutionEventKind::AssistantMessage {
            text: "a".repeat(remaining_for_exact_fit),
            note: false,
        },
    );
    let exact_batch = publication_batch(task_id, command_id, vec![first.clone(), exact_second])
        .expect("exact fit");
    assert_eq!(exact_batch.len(), 2);
    let exact_wire = serde_json::to_vec(&ClientMessage::PublishExecutionEvents {
        task_id,
        command_id,
        events: exact_batch,
    })
    .expect("encode exact");
    assert_eq!(exact_wire.len(), MAX_APPLICATION_MESSAGE_BYTES);

    // Case 2: one extra byte crosses MAX_APPLICATION_MESSAGE_BYTES -> splits to 1 event!
    let over_by_one = event(
        execution_id,
        1,
        ExecutionEventKind::AssistantMessage {
            text: "a".repeat(remaining_for_exact_fit + 1),
            note: false,
        },
    );
    let split_batch =
        publication_batch(task_id, command_id, vec![first, over_by_one]).expect("split at +1 byte");
    assert_eq!(split_batch.len(), 1);
}

#[tokio::test]
async fn connect_and_authenticate_honors_shutdown_and_timeouts() {
    use renoa_rcp_wire::{DeviceCredential, DeviceId};
    let credentials = DeviceCredentials {
        device_id: DeviceId::new(),
        credential: DeviceCredential::new("secret"),
    };

    // 1. Cancelling shutdown aborts a hung TCP/WS upgrade immediately.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("ws://{}/connect", listener.local_addr().expect("addr"));
    let accepted = Arc::new(tokio::sync::Notify::new());
    let accepted_tx = Arc::clone(&accepted);
    let _hung_tcp = tokio::spawn(async move {
        let (_stream, _) = listener.accept().await.expect("accept");
        accepted_tx.notify_one();
        std::future::pending::<()>().await;
    });
    let shutdown = CancellationToken::new();
    let drain = CancellationToken::new();
    let connect_shutdown = shutdown.clone();
    let connect_creds = credentials.clone();
    let connect_url = url.clone();
    let task = tokio::spawn(async move {
        connect_and_authenticate(
            &connect_url,
            &connect_creds,
            &connect_shutdown,
            &drain,
            true,
        )
        .await
    });
    accepted.notified().await;
    shutdown.cancel();
    let outcome = timeout(Duration::from_secs(2), task)
        .await
        .expect("shutdown cancels hung connect")
        .expect("join")
        .expect("clean shutdown outcome");
    assert!(matches!(outcome, ConnectOutcome::Shutdown));

    // 2. A hung TCP/WS upgrade times out at CONNECT_TIMEOUT (15s).
    let listener2 = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url2 = format!("ws://{}/connect", listener2.local_addr().expect("addr"));
    let accepted2 = Arc::new(tokio::sync::Notify::new());
    let accepted2_tx = Arc::clone(&accepted2);
    let _hung_tcp2 = tokio::spawn(async move {
        let (_stream, _) = listener2.accept().await.expect("accept");
        accepted2_tx.notify_one();
        std::future::pending::<()>().await;
    });
    let creds2 = credentials.clone();
    let task2 = tokio::spawn(async move {
        connect_and_authenticate(
            &url2,
            &creds2,
            &CancellationToken::new(),
            &CancellationToken::new(),
            true,
        )
        .await
    });
    accepted2.notified().await;
    tokio::time::pause();
    let err2 = timeout(Duration::from_secs(20), task2)
        .await
        .expect("connect must time out within 20s")
        .expect("join")
        .err()
        .expect("connect timeout");
    tokio::time::resume();
    assert!(matches!(err2, NodeError::Transport(ref msg) if msg.contains("timed out")));

    // 3. A hung authentication handshake times out at HANDSHAKE_TIMEOUT (15s).
    let listener3 = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url3 = format!("ws://{}/connect", listener3.local_addr().expect("addr"));
    let auth_seen = Arc::new(tokio::sync::Notify::new());
    let auth_seen_tx = Arc::clone(&auth_seen);
    let _hung_auth = tokio::spawn(async move {
        let (stream, _) = listener3.accept().await.expect("accept");
        let mut ws = tokio_tungstenite::accept_async(stream)
            .await
            .expect("upgrade");
        let _ = ws.next().await;
        auth_seen_tx.notify_one();
        std::future::pending::<()>().await;
    });
    let task3 = tokio::spawn(async move {
        connect_and_authenticate(
            &url3,
            &credentials,
            &CancellationToken::new(),
            &CancellationToken::new(),
            true,
        )
        .await
    });
    auth_seen.notified().await;
    tokio::time::pause();
    let err3 = timeout(Duration::from_secs(20), task3)
        .await
        .expect("auth must time out within 20s")
        .expect("join")
        .err()
        .expect("auth timeout");
    tokio::time::resume();
    assert!(matches!(err3, NodeError::Transport(ref msg) if msg.contains("timed out")));
}
